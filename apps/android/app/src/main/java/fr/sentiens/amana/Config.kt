package fr.sentiens.amana

import android.content.Context
import android.os.Build
import android.util.Base64
import java.io.File
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.URL
import java.security.SecureRandom
import org.json.JSONObject
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.RelayConfig
import uniffi.amana_ffi.devicePublicKey
import uniffi.amana_ffi.enroll
import uniffi.amana_ffi.invitationToken
import uniffi.amana_ffi.login
import uniffi.amana_ffi.pair
import uniffi.amana_ffi.unlockAccount

/** What was added: the account, and the recovery phrase when the account was just created. */
class Added(val account: Account, val recoveryPhrase: String? = null)

/**
 * Connecting this phone to a node's accounts. The accounts themselves are kept by [Accounts]; the
 * one in use is the one every screen talks to.
 */
object Config {
    private fun label() = Build.MODEL.filter { !it.isISOControl() }.trim().take(40).ifEmpty { "phone" }

    /** The node's address of the account in use, if there is one. */
    fun loadTicket(c: Context): String? = Accounts.active(c)?.ticket

    /** The invitation behind a scanned or pasted text (the token itself, or the web page's link). */
    fun invitation(text: String): String? = invitationToken(text)

    /**
     * The node's address (`amana-peer:…`) for what the user typed: the address itself, or the web
     * address of the node (a domain name, `host:port`, or a URL), which tells it at
     * `/.well-known/amana`. Without a scheme, https comes first; plain http is tried only for a
     * node of the local network, where nobody can sit in between. Blocking: not on the UI thread.
     */
    fun resolveServer(text: String): String {
        val t = text.trim()
        if (t.startsWith("amana-peer:")) return t
        val explicit = Regex("^(https?)://", RegexOption.IGNORE_CASE).find(t)?.groupValues?.get(1)?.lowercase()
        val host = t.removePrefix(explicit?.let { "$it://" } ?: "").substringBefore('/')
        if (host.isEmpty()) throw UserFacing(R.string.error_server_missing)
        val hostname = host.substringBefore(':').trim('[', ']')
        val schemes = when {
            explicit == "http" -> if (isLocal(hostname)) listOf("http") else throw UserFacing(R.string.error_http_public)
            explicit == "https" -> listOf("https")
            isLocal(hostname) -> listOf("https", "http")
            else -> listOf("https")
        }
        var last: Exception? = null
        for (scheme in schemes) {
            try {
                return fetchTicket("$scheme://$host/.well-known/amana")
            } catch (e: Exception) {
                last = e
            }
        }
        throw UserFacing(R.string.error_server_unreachable, host, last?.asText() ?: UiText.of(R.string.error_no_answer))
    }

    private fun fetchTicket(url: String): String {
        val connection = URL(url).openConnection() as HttpURLConnection
        try {
            connection.connectTimeout = 6000
            connection.readTimeout = 6000
            connection.instanceFollowRedirects = false
            if (connection.responseCode != 200) throw UserFacing(R.string.error_not_a_node, connection.responseCode)
            val body = connection.inputStream.use { it.readBytes() }.take(65536).toByteArray().toString(Charsets.UTF_8)
            val ticket = JSONObject(body).getString("ticket")
            if (!ticket.startsWith("amana-peer:")) throw UserFacing(R.string.error_unexpected_answer)
            return ticket
        } finally {
            connection.disconnect()
        }
    }

    /** A name or address that only the local network can have: private ranges, `.local`, localhost. */
    private fun isLocal(host: String): Boolean {
        val h = host.lowercase()
        if (h == "localhost" || h.endsWith(".local") || h.endsWith(".lan") || h.endsWith(".home.arpa")) return true
        if (!h.matches(Regex("[0-9.]+|[0-9a-f:]+")) ) return false
        return try { InetAddress.getByName(h).let { it.isSiteLocalAddress || it.isLoopbackAddress || it.isLinkLocalAddress } } catch (_: Exception) { false }
    }

    // ----- Adding an account -------------------------------------------------------------------

    /** Connects this phone with the pairing code of an account (web page: Devices, Connect a phone). */
    fun addWithCode(c: Context, token: String): Added {
        val id = Accounts.newId()
        val key = "client-$id.key"
        val seed = DeviceKeys.create(c, key)
        try {
            val paired = pair(token.trim(), seed, label())
            return finish(c, Account(id, paired.account, paired.ticket, key, "node-$id.relay"), null)
        } catch (e: Exception) {
            DeviceKeys.delete(c, key)
            throw e
        } finally {
            seed.fill(0)
        }
    }

    /** Connects this phone to an account with its name and passphrase, on the node at `ticket`. */
    fun addWithLogin(c: Context, ticket: String, name: String, passphrase: String): Added {
        val id = Accounts.newId()
        val key = "client-$id.key"
        val seed = DeviceKeys.create(c, key)
        try {
            val paired = login(ticket.trim(), seed, name.trim(), passphrase, label())
            return finish(c, Account(id, paired.account, paired.ticket, key, "node-$id.relay"), null)
        } catch (e: Exception) {
            DeviceKeys.delete(c, key)
            throw e
        } finally {
            seed.fill(0)
        }
    }

    /** Creates the account the invitation was issued for; the node's address is kept. */
    fun addWithInvitation(c: Context, invitation: String, passphrase: String): Added {
        val id = Accounts.newId()
        val key = "client-$id.key"
        val seed = DeviceKeys.create(c, key)
        try {
            val e = enroll(invitation, seed, passphrase)
            return finish(c, Account(id, e.account, e.ticket, key, "node-$id.relay"), e.recoveryPhrase)
        } catch (e: Exception) {
            DeviceKeys.delete(c, key)
            throw e
        } finally {
            seed.fill(0)
        }
    }

    /**
     * Gives the node a secret of this phone, with which it unlocks the account after a restart,
     * keeps that secret sealed by the Keystore, and makes the account the one in use. A node that
     * does not take it (an older one) leaves the account without: it asks for the passphrase.
     */
    private fun finish(c: Context, account: Account, recovery: String?): Added {
        var done = account
        try {
            val secret = ByteArray(32).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }
            DeviceKeys.use(c, account) { AmanaClient.connect(account.ticket, it, null) }.setDeviceSecret(secret)
            done = account.copy(secret = SecretBox.seal(secret))
        } catch (e: Exception) {
            // An older node does not take it: the account is kept without, and the passphrase is asked after a restart of the node.
            android.util.Log.w("Config", "the node did not take the phone's unlock secret", e)
        }
        Accounts.add(c, done).forEach { AccountData.forget(c, it) }
        return Added(done, recovery)
    }

    // ----- Using the account in use ------------------------------------------------------------

    fun connect(c: Context): AmanaClient =
        connect(c, Accounts.active(c) ?: throw UserFacing(R.string.error_no_account))

    /**
     * Connects to an account. The account may be locked (the node restarted): its unlock secret,
     * if the phone has one, is given first, so no passphrase is needed.
     */
    fun connect(c: Context, a: Account): AmanaClient {
        val secret = a.secret?.let { SecretBox.open(it) }
        val relay = loadRelay(c, a)
        val client = DeviceKeys.use(c, a) { AmanaClient.connectUnlocking(a.ticket, it, relay, secret) }
        learnRelay(c, a, client)
        NetworkWatch.track(c, client)
        return client
    }

    /**
     * Logs out of an account: the node is told to forget this phone (its authorization and its
     * unlock secret), then the phone forgets the account. With `force`, the phone forgets it even
     * when the node cannot be reached (the node then still lists this phone as a device).
     */
    fun logout(c: Context, a: Account, force: Boolean) {
        try {
            connect(c, a).logout()
        } catch (e: Exception) {
            if (!force) throw e
        }
        Accounts.remove(c, a.id)?.let { AccountData.forget(c, it) }
    }

    /** Unlocks an account with its passphrase (the node restarted and the phone has no unlock secret). */
    fun unlock(c: Context, a: Account, passphrase: String) {
        val relay = loadRelay(c, a)
        DeviceKeys.use(c, a) { unlockAccount(a.ticket, it, relay, passphrase) }
    }

    /** To authorize on the node: `amana remote authorize <key> --label phone`. */
    fun deviceKey(c: Context, a: Account): String = DeviceKeys.use(c, a) { devicePublicKey(it) }

    // The relay of the node, learned over a first connection: with it, the phone can still reach
    // the node when no direct path exists (mobile data). Only devices the node's owner authorized
    // on the node itself are given it; the others keep a marker so they do not ask each time.
    private fun relayFile(c: Context, a: Account) = File(c.filesDir, a.relayFile)

    private fun loadRelay(c: Context, a: Account): RelayConfig? = try {
        val text = relayFile(c, a).takeIf { it.exists() }?.readText().orEmpty()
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

    private fun learnRelay(c: Context, a: Account, client: AmanaClient) {
        val file = relayFile(c, a)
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
