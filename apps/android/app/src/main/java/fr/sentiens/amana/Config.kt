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
        val client = AmanaClient.connect(ticket, keyPath(c), relay)
        learnRelay(c, client)
        return client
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
