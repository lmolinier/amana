package fr.sentiens.amana

import android.content.Context
import java.io.File
import uniffi.amana_ffi.generateDeviceKey

/**
 * This phone's key for each account (its identity on the node). The 32 secret bytes are sealed by
 * a key of the Android Keystore, which lives in the phone's secure hardware when it has some (a
 * secure element, StrongBox, or the trusted execution environment) and never leaves it: what is
 * in the app's files is useless without that hardware. The bytes are in memory only while a
 * connection is made, then wiped; the Rust library keeps nothing of them on disk.
 *
 * A key that an earlier version wrote as plain hexadecimal is sealed the first time it is read.
 */
object DeviceKeys {
    private const val SEALED = "sealed1:"
    private val HEX = Regex("[0-9a-f]{64}")

    private fun file(c: Context, name: String) = File(c.filesDir, name)

    /** Makes a new key, sealed in the file `name`, and gives its bytes (to wipe after use). */
    fun create(c: Context, name: String): ByteArray {
        val key = generateDeviceKey()
        try {
            write(c, name, key)
        } catch (e: Exception) {
            key.fill(0)
            throw e
        }
        return key
    }

    /** Runs `use` with the key's bytes, which are wiped when it returns. */
    fun <T> use(c: Context, a: Account, use: (ByteArray) -> T): T = use(c, a.keyFile, use)

    fun <T> use(c: Context, name: String, use: (ByteArray) -> T): T {
        val key = read(c, name)
        try {
            return use(key)
        } finally {
            key.fill(0)
        }
    }

    fun delete(c: Context, name: String) {
        file(c, name).delete()
    }

    private fun read(c: Context, name: String): ByteArray {
        val text = try { file(c, name).readText().trim() } catch (e: java.io.IOException) { throw UserFacing(R.string.error_key_missing) }
        if (HEX.matches(text)) { // before the sealing: sealed now
            val key = hex(text)
            write(c, name, key)
            return key
        }
        val sealed = text.removePrefix(SEALED).takeIf { text.startsWith(SEALED) }
        val plain = sealed?.let { SecretBox.open(it) }
        if (plain == null || !HEX.matches(plain)) throw UserFacing(R.string.error_key_unreadable)
        return hex(plain)
    }

    private fun write(c: Context, name: String, key: ByteArray) {
        val sealed = SEALED + SecretBox.seal(key.joinToString("") { "%02x".format(it) })
        val target = file(c, name)
        val tmp = File(c.filesDir, "$name.tmp")
        tmp.writeText(sealed)
        if (!tmp.renameTo(target)) { target.writeText(sealed); tmp.delete() }
    }

    private fun hex(s: String) = ByteArray(32) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
}
