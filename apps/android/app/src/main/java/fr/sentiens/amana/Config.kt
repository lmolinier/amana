package fr.sentiens.amana

import android.content.Context
import android.os.Build
import java.io.File
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.devicePublicKey
import uniffi.amana_ffi.pair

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
        return paired.account
    }

    /** To authorize on the node: `amana remote authorize <key> --label phone`. */
    fun deviceKey(c: Context): String = devicePublicKey(keyPath(c))

    fun connect(c: Context): AmanaClient {
        val ticket = loadTicket(c) ?: throw IllegalStateException("No node configured: open the Amana app and paste the node's ticket.")
        return AmanaClient.connect(ticket, keyPath(c))
    }
}
