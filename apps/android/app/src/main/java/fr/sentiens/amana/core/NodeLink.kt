package fr.sentiens.amana.core

import fr.sentiens.amana.backup.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.content.Context
import android.os.Handler
import android.os.Looper
import java.util.concurrent.CopyOnWriteArrayList

/**
 * Whether the node of the account in use can be reached: green when it answers, orange while it is
 * being looked at or when it answers slowly, red when it cannot be reached. It is looked at while
 * the app is on screen, and shown on the account's mark (top bar and account sheet).
 */
object NodeLink {
    enum class State { CHECKING, OK, SLOW, DOWN }

    class Status(
        val state: State,
        /** What to say about it: the way, the round trip, or why not. */
        val detail: String,
        /** `direct` or `relay` (empty when not known), and the round trip in milliseconds (-1 when not known). */
        val way: String = "",
        val rttMs: Long = -1,
        /** [LOCAL] (the node is on this network), [INTERNET] (direct, across the Internet), [RELAY] or empty (not known). */
        val route: String = "",
    )

    const val LOCAL = "local"
    const val INTERNET = "internet"
    const val RELAY = "relay"

    /**
     * Where a path leads: the node's own network when it is reached directly at a private address
     * (home, office), the Internet when it is reached directly at a public one (the NAT was
     * punched), or through the relay.
     */
    fun routeOf(c: Context, ticket: String?, kind: String?, addr: String?): String {
        if (kind == "relay") return RELAY
        if (kind != "direct" || addr.isNullOrEmpty()) return ""
        val host = addr.substringBeforeLast(':').removePrefix("[").removeSuffix("]").substringBefore('%')
        val ip = try { java.net.InetAddress.getByName(host) } catch (_: Exception) { return INTERNET }
        if (isPrivate(ip)) return LOCAL
        // The phone may reach the node's public address (the router loops it back) while sitting on
        // the node's own network: the ticket's private addresses say where the node lives.
        return if (ticket != null && onNodeNetwork(c, ticket)) LOCAL else INTERNET
    }

    private fun isPrivate(ip: java.net.InetAddress): Boolean {
        val ula = ip.address.size == 16 && (ip.address[0].toInt() and 0xFE) == 0xFC // fc00::/7
        return ip.isSiteLocalAddress || ip.isLinkLocalAddress || ip.isLoopbackAddress || ula
    }

    private val ticketAddresses = java.util.concurrent.ConcurrentHashMap<String, List<java.net.InetAddress>>()

    /** Whether the phone's Wi-Fi or Ethernet network holds one of the private addresses the node announces. */
    fun onNodeNetwork(c: Context, ticket: String): Boolean {
        val theirs = ticketAddresses.getOrPut(ticket) {
            uniffi.amana_ffi.ticketAddresses(ticket).mapNotNull { runCatching { java.net.InetAddress.getByName(it) }.getOrNull() }.filter { isPrivate(it) }
        }
        if (theirs.isEmpty()) return false
        val cm = c.getSystemService(android.net.ConnectivityManager::class.java) ?: return false
        val net = cm.activeNetwork ?: return false
        val caps = cm.getNetworkCapabilities(net) ?: return false
        if (!caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) && !caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET)) return false
        val mine = cm.getLinkProperties(net)?.linkAddresses ?: return false
        return theirs.any { t -> mine.any { m -> sameSubnet(m.address.address, t.address, m.prefixLength) } }
    }

    private fun sameSubnet(a: ByteArray, b: ByteArray, prefix: Int): Boolean {
        if (a.size != b.size) return false
        for (i in 0 until prefix / 8) if (a[i] != b[i]) return false
        val rest = prefix % 8
        if (rest == 0) return true
        val mask = (0xFF shl (8 - rest)) and 0xFF
        return (a[prefix / 8].toInt() and mask) == (b[prefix / 8].toInt() and mask)
    }

    @Volatile var status = Status(State.CHECKING, "")
        private set

    private val handler = Handler(Looper.getMainLooper())
    private val listeners = CopyOnWriteArrayList<() -> Unit>()
    private var app: Context? = null
    private var running = false
    private var probing = false
    private val again = Runnable { check() }

    fun listen(l: () -> Unit) { listeners.add(l) }
    fun unlisten(l: () -> Unit) { listeners.remove(l) }

    fun color(state: State = status.state): Int = when (state) {
        State.OK -> R.color.ok
        State.DOWN -> R.color.bad
        else -> R.color.warn
    }

    private fun set(s: Status) { status = s; listeners.forEach { it() } }

    /** The app is on screen: look at the link now, then every 20 seconds. */
    fun start(c: Context) {
        app = c.applicationContext
        running = true
        check()
    }

    fun stop() {
        running = false
        handler.removeCallbacks(again)
    }

    /** Another account is in use (or the node changed): what was known is no longer true. */
    fun reset(c: Context) {
        app = c.applicationContext
        set(Status(State.CHECKING, ""))
        // A probe of the other account may still be waiting: its answer is dropped, so it never
        // says it is over.
        probing = false
        check()
    }

    /** Reaches the node and reads the path of the connection: where it goes, and how fast it answers. */
    fun check() {
        val c = app ?: return
        handler.removeCallbacks(again)
        if (probing) return
        if (!Accounts.hasActive(c)) return
        probing = true
        val account = Accounts.activeId(c)
        Node.async(c, { client -> val t = System.nanoTime(); client.spaces(); (System.nanoTime() - t) / 1_000_000 to client.paths() }) { r ->
            probing = false
            if (account != Accounts.activeId(c)) { check(); return@async }
            r.onSuccess { (ms, paths) ->
                val used = paths.firstOrNull { it.selected } ?: paths.firstOrNull()
                val route = routeOf(c, Accounts.active(c)?.ticket, used?.kind, used?.addr)
                val way = when (route) { RELAY -> c.s(R.string.backup_via_relay); LOCAL -> c.s(R.string.backup_via_local); INTERNET -> c.s(R.string.backup_via_direct); else -> "" }
                val rtt = used?.rttMs?.takeIf { it > 0uL }?.toLong() ?: ms
                val detail = c.s(R.string.backup_connected) + listOf(way, "$rtt ms").filter { it.isNotEmpty() }.joinToString(" · ", " · ")
                set(Status(if (ms > SLOW_MS) State.SLOW else State.OK, detail, used?.kind.orEmpty(), rtt, route))
            }.onFailure {
                set(Status(State.DOWN, c.s(R.string.backup_cannot_reach, BackupText.explain(c, Node.message(it), PhotoSettings(c, account).space))))
            }
            if (running) handler.postDelayed(again, 20_000)
        }
    }

    /** A round trip longer than this is called slow. */
    private const val SLOW_MS = 1500
}
