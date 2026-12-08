package fr.sentiens.amana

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
    )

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
        check()
    }

    /** Reaches the node and reads the path of the connection: where it goes, and how fast it answers. */
    fun check() {
        val c = app ?: return
        handler.removeCallbacks(again)
        if (probing) return
        if (Config.loadTicket(c) == null) return
        probing = true
        val account = Accounts.activeId(c)
        Node.async(c, { client -> val t = System.nanoTime(); client.spaces(); (System.nanoTime() - t) / 1_000_000 to client.paths() }) { r ->
            probing = false
            if (account != Accounts.activeId(c)) { check(); return@async }
            r.onSuccess { (ms, paths) ->
                val used = paths.firstOrNull { it.selected } ?: paths.firstOrNull()
                val way = when (used?.kind) { "relay" -> c.s(R.string.backup_via_relay); "direct" -> c.s(R.string.backup_via_direct); else -> "" }
                val rtt = used?.rttMs?.takeIf { it > 0uL }?.toLong() ?: ms
                val detail = c.s(R.string.backup_connected) + listOf(way, "$rtt ms").filter { it.isNotEmpty() }.joinToString(" · ", " · ")
                set(Status(if (ms > SLOW_MS) State.SLOW else State.OK, detail, used?.kind.orEmpty(), rtt))
            }.onFailure {
                set(Status(State.DOWN, c.s(R.string.backup_cannot_reach, BackupText.explain(c, Node.message(it), PhotoSettings(c, account).space))))
            }
            if (running) handler.postDelayed(again, 20_000)
        }
    }

    /** A round trip longer than this is called slow. */
    private const val SLOW_MS = 1500
}
