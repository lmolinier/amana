package fr.sentiens.amana

import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyProperties
import android.util.Base64
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONArray
import org.json.JSONObject

/**
 * Seals a small secret with a key that lives in the Android Keystore and never leaves it: what is
 * stored in the app's files is useless without this phone's hardware-backed key.
 */
object SecretBox {
    private const val ALIAS = "amana-device-secrets"

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        // A new key goes to the dedicated security chip (StrongBox) when the phone has one, else to
        // the trusted execution environment.
        return try {
            generate(strongBox = true)
        } catch (_: Exception) {
            generate(strongBox = false)
        }
    }

    private fun generate(strongBox: Boolean): SecretKey {
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
        if (strongBox && Build.VERSION.SDK_INT >= 28) spec.setIsStrongBoxBacked(true)
        generator.init(spec.build())
        return generator.generateKey()
    }

    /** Where the sealing key lives: [STRONGBOX], [TEE] (secure hardware of the phone) or [SOFTWARE]. */
    fun protection(): Int = try {
        val key = key()
        val info = SecretKeyFactory.getInstance(key.algorithm, "AndroidKeyStore").getKeySpec(key, KeyInfo::class.java) as KeyInfo
        when {
            Build.VERSION.SDK_INT >= 31 -> when (info.securityLevel) {
                KeyProperties.SECURITY_LEVEL_STRONGBOX -> STRONGBOX
                KeyProperties.SECURITY_LEVEL_TRUSTED_ENVIRONMENT -> TEE
                else -> SOFTWARE
            }
            @Suppress("DEPRECATION") info.isInsideSecureHardware -> TEE
            else -> SOFTWARE
        }
    } catch (_: Exception) {
        SOFTWARE
    }

    const val STRONGBOX = 2
    const val TEE = 1
    const val SOFTWARE = 0

    /** `iv:ciphertext`, both in base64. */
    fun seal(plain: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.doFinal(plain.toByteArray())
        return Base64.encodeToString(cipher.iv, Base64.NO_WRAP) + ":" + Base64.encodeToString(sealed, Base64.NO_WRAP)
    }

    /** The secret, or null when it cannot be opened (the key is gone: the phone was restored). */
    fun open(sealed: String): String? = try {
        val (iv, data) = sealed.split(':', limit = 2)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            .apply { init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, Base64.decode(iv, Base64.NO_WRAP))) }
        String(cipher.doFinal(Base64.decode(data, Base64.NO_WRAP)))
    } catch (_: Exception) {
        null
    }
}

/**
 * An account of a node, kept on the phone: where the node is, this phone's key for it, and the
 * secret the node unlocks the account with after a restart (never the passphrase).
 */
data class Account(
    val id: String,
    /** The account's name on the node. */
    val name: String,
    /** The node's address (`amana-peer:…`): it carries the node's key, required on every connection. */
    val ticket: String,
    /** File names, in the app's private storage. */
    val keyFile: String,
    val relayFile: String,
    /** The unlock secret, sealed by [SecretBox]; null when the node does not give that. */
    val secret: String? = null,
)

/** The accounts of this phone, and the one in use. */
object Accounts {
    private const val FILE = "accounts.json"
    private val lock = Any()

    private fun file(c: Context) = File(c.filesDir, FILE)

    /** What the file says, kept in memory: the file is read once, not at every tap. */
    private var cached: Pair<String?, List<Account>>? = null

    private fun parse(text: String): Pair<String?, List<Account>> {
        val json = JSONObject(text)
        val list = json.getJSONArray("accounts")
        return json.optString("active").ifEmpty { null } to (0 until list.length()).map {
            val a = list.getJSONObject(it)
            Account(
                a.getString("id"), a.getString("name"), a.getString("ticket"),
                a.getString("key"), a.getString("relay"), a.optString("secret").ifEmpty { null },
            )
        }
    }

    /**
     * The accounts. A file that cannot be read is not taken for "no account": the last good copy
     * (`.bak`, made at each write) is used, and the unreadable file is kept aside (`.corrupt`).
     */
    private fun read(c: Context): Pair<String?, List<Account>> = cached ?: load(c).also { cached = it }

    private fun load(c: Context): Pair<String?, List<Account>> {
        val f = file(c)
        if (!f.exists()) return null to emptyList()
        try {
            return parse(f.readText())
        } catch (_: Exception) {
            val bak = File(c.filesDir, "$FILE.bak")
            f.copyTo(File(c.filesDir, "$FILE.corrupt"), overwrite = true)
            return try { parse(bak.readText()).also { bak.copyTo(f, overwrite = true) } } catch (_: Exception) { null to emptyList() }
        }
    }

    private fun write(c: Context, active: String?, accounts: List<Account>) {
        val json = JSONObject().apply {
            put("active", active ?: "")
            put("accounts", JSONArray().apply {
                accounts.forEach {
                    put(JSONObject().apply {
                        put("id", it.id); put("name", it.name); put("ticket", it.ticket)
                        put("key", it.keyFile); put("relay", it.relayFile); put("secret", it.secret ?: "")
                    })
                }
            })
        }
        val f = file(c)
        if (f.exists()) runCatching { f.copyTo(File(c.filesDir, "$FILE.bak"), overwrite = true) }
        val tmp = File(c.filesDir, "$FILE.tmp")
        tmp.writeText(json.toString())
        if (!tmp.renameTo(f)) { f.writeText(json.toString()); tmp.delete() }
        cached = active to accounts
    }

    fun list(c: Context): List<Account> = synchronized(lock) { migrate(c); read(c).second }

    fun active(c: Context): Account? = synchronized(lock) {
        migrate(c)
        val (id, accounts) = read(c)
        accounts.firstOrNull { it.id == id } ?: accounts.firstOrNull()
    }

    fun activeId(c: Context): String = active(c)?.id ?: ""

    fun setActive(c: Context, id: String) = synchronized(lock) {
        val (_, accounts) = read(c)
        if (accounts.any { it.id == id }) write(c, id, accounts)
    }

    /**
     * Adds an account and makes it the one in use. An account of the same node and name replaces
     * the one already there (its key is dropped: the phone has a new one).
     */
    fun add(c: Context, account: Account) = synchronized(lock) {
        val (_, accounts) = read(c)
        val (same, others) = accounts.partition { it.ticket == account.ticket && it.name == account.name }
        same.forEach { forget(c, it) }
        write(c, account.id, others + account)
    }

    /** Replaces an account (its secret, its name) in place. */
    fun update(c: Context, account: Account) = synchronized(lock) {
        val (active, accounts) = read(c)
        write(c, active, accounts.map { if (it.id == account.id) account else it })
    }

    fun remove(c: Context, id: String) = synchronized(lock) {
        val (active, accounts) = read(c)
        accounts.firstOrNull { it.id == id }?.let { forget(c, it) }
        val rest = accounts.filter { it.id != id }
        write(c, if (active == id) rest.firstOrNull()?.id else active, rest)
    }

    private fun forget(c: Context, a: Account) {
        File(c.filesDir, a.keyFile).delete()
        File(c.filesDir, a.relayFile).delete()
        PhotoSync.forget(c, a.id) // its backup goes with it
        Library.forget(c, a.id) // and what its gallery kept
    }

    fun newId(): String = (1..8).joinToString("") { "0123456789abcdef"[kotlin.random.Random.nextInt(16)].toString() }

    /**
     * Before the accounts, the phone had one node: its ticket, its key and its relay in three
     * files. They become the first account, as they are.
     */
    private fun migrate(c: Context) {
        if (cached != null || file(c).exists()) return
        val ticket = File(c.filesDir, "node.ticket").takeIf { it.exists() }?.readText()?.trim()?.takeIf { it.isNotEmpty() } ?: return
        val account = Account("first", c.s(R.string.backup_default_account_name), ticket, "client.key", "node.relay")
        write(c, account.id, listOf(account))
    }
}
