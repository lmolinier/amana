package fr.sentiens.amana.gallery

import fr.sentiens.amana.ui.*
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.util.LruCache
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

/** The micro previews of a space: all in one file (`stem`, size, JPEG, one after the other), all in memory. */
internal class Micro(val file: File) {
    private val bytes = ConcurrentHashMap<String, ByteArray>()
    @Volatile private var loaded = false
    private val decoded = LruCache<String, Drawable.ConstantState>(3000)

    /** Counts what is read through it: where the last whole record ends. */
    private class Counting(input: java.io.InputStream) : java.io.FilterInputStream(input) {
        var count = 0L
        override fun read(): Int = super.read().also { if (it >= 0) count++ }
        override fun read(b: ByteArray, off: Int, len: Int): Int = super.read(b, off, len).also { if (it > 0) count += it }
    }

    init {
        val loader = Executors.newSingleThreadExecutor { r -> Thread(r, "micro-load").apply { isDaemon = true } }
        loader.execute {
            runCatching {
                if (file.exists()) {
                    var whole = 0L
                    Counting(file.inputStream().buffered()).use { counted ->
                        val i = DataInputStream(counted)
                        while (true) {
                            val stem = runCatching { i.readUTF() }.getOrNull() ?: break
                            val data = runCatching { ByteArray(i.readInt()).also { i.readFully(it) } }.getOrNull() ?: break
                            bytes[stem] = data
                            whole = counted.count
                        }
                    }
                    // A record cut short (the app was killed while writing): what is appended
                    // after it would be read as part of it, and nothing after it would come back.
                    if (whole < file.length()) java.io.RandomAccessFile(file, "rw").use { it.setLength(whole) }
                }
            }
            loaded = true
            loader.shutdown() // not a thread kept for the life of the process, for each space
        }
    }

    fun has(stem: String) = bytes.containsKey(stem)

    /** The preview as a drawable, smoothed when it is stretched; null if there is none (yet). */
    fun preview(ctx: Context, stem: String): Drawable? {
        decoded.get(stem)?.let { return it.newDrawable(ctx.resources) }
        val data = bytes[stem] ?: return null
        val bitmap = BitmapFactory.decodeByteArray(data, 0, data.size) ?: return null
        val drawable = BitmapDrawable(ctx.resources, bitmap).apply { isFilterBitmap = true }
        decoded.put(stem, drawable.constantState)
        return drawable
    }

    @Synchronized
    fun add(found: List<Pair<String, ByteArray>>) {
        if (found.isEmpty()) return
        file.parentFile?.mkdirs()
        DataOutputStream(FileOutputStream(file, true).buffered()).use { o ->
            found.forEach { (stem, data) ->
                if (bytes.putIfAbsent(stem, data) == null) { o.writeUTF(stem); o.writeInt(data.size); o.write(data) }
            }
        }
    }
}

/** The micro previews of every space of every account, loaded when first asked for. */
internal object MicroPreviews {
    private val micros = ConcurrentHashMap<String, Micro>()

    fun of(ctx: Context, account: String, space: String): Micro =
        micros.getOrPut("$account/$space") { Micro(File(ctx.cacheDir, "micro/$account/${space.replace('/', '_')}.bin")) }

    fun forgetAccount(account: String) { micros.keys.removeAll { it.startsWith("$account/") } }

    fun clear() = micros.clear()

    /** A 32 px JPEG made from a thumbnail. */
    fun from(jpeg: ByteArray): ByteArray? {
        val small = BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size, BitmapFactory.Options().apply { inSampleSize = 8 }) ?: return null
        return java.io.ByteArrayOutputStream().also { small.compress(Bitmap.CompressFormat.JPEG, 45, it); small.recycle() }.toByteArray()
    }
}
