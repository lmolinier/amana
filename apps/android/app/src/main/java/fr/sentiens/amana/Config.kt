package fr.sentiens.amana

import android.content.Context
import android.os.Build
import java.io.File
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.devicePublicKey
import uniffi.amana_ffi.Enrolled
import uniffi.amana_ffi.enroll
import uniffi.amana_ffi.invitationToken
import uniffi.amana_ffi.RelayConfig
import uniffi.amana_ffi.diagnose
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import uniffi.amana_ffi.pair
import org.json.JSONObject
import android.util.Base64

/** The node's ticket and this device's key, in the app's private storage. */
object Config {
    private fun ticketFile(c: Context) = File(c.filesDir, "node.ticket")
    private fun keyPath(c: Context) = File(c.filesDir, "client.key").path

    fun loadTicket(c: Context): String? =
        ticketFile(c).takeIf { it.exists() }?.readText()?.trim()?.takeIf { it.isNotEmpty() }

    fun saveTicket(c: Context, ticket: String) = ticketFile(c).writeText(ticket.trim())

    /**
     * Connects this phone with the pairing code of the account (web page: Devices, Connect a
     * phone). The node's key comes with the code, and is the only one the app will talk to.
     */
    fun pairWith(c: Context, token: String): String {
        val label = Build.MODEL.filter { !it.isISOControl() }.trim().take(40).ifEmpty { "phone" }
        val paired = pair(token.trim(), keyPath(c), label)
        saveTicket(c, paired.ticket)
        relayFile(c).delete()
        return paired.account
    }

    /** The invitation behind a scanned or pasted text (the token itself, or the web page's link). */
    fun invitation(text: String): String? = invitationToken(text)

    /** Creates the account the invitation was issued for; the node's address is kept. */
    fun enrollWith(c: Context, invitation: String, passphrase: String): Enrolled {
        val enrolled = enroll(invitation, keyPath(c), passphrase)
        saveTicket(c, enrolled.ticket)
        relayFile(c).delete()
        return enrolled
    }

    /** To authorize on the node: `amana remote authorize <key> --label phone`. */
    fun deviceKey(c: Context): String = devicePublicKey(keyPath(c))

    fun connect(c: Context): AmanaClient {
        val ticket = loadTicket(c) ?: throw IllegalStateException("No node configured: open the Amana app and paste the node's ticket.")
        val relay = loadRelay(c)
        val client = try {
            AmanaClient.connect(ticket, keyPath(c), relay)
        } catch (e: Exception) {
            logConnection(c, "FAILED (${network(c)}, relay ${relay?.url ?: "unknown"}): ${e.message}")
            throw e
        }
        logConnection(c, "ok (${network(c)}, relay ${relay?.url ?: "unknown"}): ${client.paths().joinToString("; ") { pathText(it) }}")
        learnRelay(c, client)
        return client
    }

    private fun pathText(p: uniffi.amana_ffi.PathReport) =
        "${p.kind} ${p.addr} ${p.rttMs}ms${if (p.selected) " *" else ""}"

    /** The kind of network the phone is on, to read the log with: Wi-Fi, mobile data, none. */
    fun network(c: Context): String = try {
        val cm = c.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
        val caps = cm.getNetworkCapabilities(cm.activeNetwork)
        when {
            caps == null -> "no network"
            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) -> "Wi-Fi"
            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_CELLULAR) -> "mobile data"
            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
            else -> "other network"
        }
    } catch (_: Exception) {
        "unknown network"
    }

    // The last connections, whoever made them (the screens, the photo backup in the background):
    // when a pass fails at night, this says on which network and through which path.
    private fun connectionLog(c: Context) = File(c.filesDir, "connections.log")

    @Synchronized
    private fun logConnection(c: Context, line: String) {
        val stamp = SimpleDateFormat("MM-dd HH:mm:ss", Locale.US).format(Date())
        val lines = (connectionLog(c).takeIf { it.exists() }?.readLines().orEmpty() + "$stamp $line").takeLast(30)
        runCatching { connectionLog(c).writeText(lines.joinToString("\n")) }
    }

    @Synchronized
    fun recentConnections(c: Context): List<String> =
        connectionLog(c).takeIf { it.exists() }?.readLines().orEmpty().asReversed()

    /**
     * Tries the node now and reports what is known, as text to read or send: what the ticket points
     * to, the relay the app uses and whether it accepts it, the path taken, the last connections.
     * Blocking: call it off the main thread.
     */
    fun diagnosis(c: Context): String {
        val ticket = loadTicket(c) ?: return "No node configured."
        val relay = loadRelay(c)
        val d = diagnose(ticket, keyPath(c), relay)
        val out = StringBuilder()
        out.appendLine("Network: ${network(c)}")
        out.appendLine("Node: ${d.nodeDevice.take(16)}")
        out.appendLine("Addresses in the ticket: ${d.nodeAddresses.joinToString().ifEmpty { "none" }}")
        out.appendLine("Relay in the ticket: ${d.nodeRelays.joinToString().ifEmpty { "none" }}")
        out.appendLine(
            "Relay used by the app: " + (d.ownRelay?.let { "$it (token ${if (relay?.authToken != null) "set" else "none"})" }
                ?: "none: the app can only connect directly. Open it once on the home network, with a node that has a relay, to learn it."),
        )
        d.relays.forEach {
            out.appendLine(
                "Relay link: ${it.url} " + when {
                    it.connected -> "connected"
                    it.denied != null -> "REFUSED: ${it.denied}"
                    it.error != null -> "not connected: ${it.error}"
                    else -> "not connected"
                },
            )
        }
        out.appendLine(if (d.reached) "Node reached in ${d.elapsedMs} ms" else "Node NOT reached after ${d.elapsedMs} ms: ${d.error}")
        d.paths.forEach { out.appendLine("  path: ${pathText(it)}") }
        out.appendLine()
        out.appendLine("Recent connections:")
        recentConnections(c).take(15).forEach { out.appendLine("  $it") }
        return out.toString().trimEnd()
    }

    // The relay of the node, learned over a first connection: with it, the phone can still reach
    // the node when no direct path exists (mobile data). Only devices the node's owner authorized
    // on the node itself are given it; the others keep a marker so they do not ask each time.
    private fun relayFile(c: Context) = File(c.filesDir, "node.relay")

    private fun loadRelay(c: Context): RelayConfig? = try {
        val text = relayFile(c).takeIf { it.exists() }?.readText().orEmpty()
        if (text.isBlank()) null else JSONObject(text).let {
            RelayConfig(
                url = it.getString("url"),
                quicPort = if (it.has("quic_port")) it.getInt("quic_port").toUShort() else null,
                authToken = it.optString("auth_token").ifEmpty { null },
                caPem = it.optString("ca_pem").ifEmpty { null }?.let { b -> Base64.decode(b, Base64.NO_WRAP) },
            )
        }
    } catch (_: Exception) {
        null
    }

    private fun learnRelay(c: Context, client: AmanaClient) {
        val file = relayFile(c)
        val fresh = file.exists() && System.currentTimeMillis() - file.lastModified() < RELAY_REFRESH_MS
        if (fresh) return
        try {
            val info = client.relayInfo()
            val json = if (info == null) "" else JSONObject().apply {
                put("url", info.url)
                info.quicPort?.let { put("quic_port", it.toInt()) }
                info.authToken?.let { put("auth_token", it) }
                info.caPem?.let { put("ca_pem", Base64.encodeToString(it, Base64.NO_WRAP)) }
            }.toString()
            file.writeText(json)
        } catch (_: Exception) {
            // Not allowed, or the node is an older version: try again later, without a relay now.
        }
    }

    private const val RELAY_REFRESH_MS = 24L * 3600 * 1000
}
