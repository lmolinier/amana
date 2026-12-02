package fr.sentiens.amana

import android.content.Context
import java.io.File
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.devicePublicKey

/** The node's ticket and this device's key, in the app's private storage. */
object Config {
    private fun ticketFile(c: Context) = File(c.filesDir, "node.ticket")
    private fun keyPath(c: Context) = File(c.filesDir, "client.key").path

    fun loadTicket(c: Context): String? =
        ticketFile(c).takeIf { it.exists() }?.readText()?.trim()?.takeIf { it.isNotEmpty() }

    fun saveTicket(c: Context, ticket: String) = ticketFile(c).writeText(ticket.trim())

    /** To authorize on the node: `amana remote authorize <key> --label phone`. */
    fun deviceKey(c: Context): String = devicePublicKey(keyPath(c))

    fun connect(c: Context): AmanaClient {
        val ticket = loadTicket(c) ?: throw IllegalStateException("No node configured: open the Amana app and paste the node's ticket.")
        return AmanaClient.connect(ticket, keyPath(c))
    }
}
