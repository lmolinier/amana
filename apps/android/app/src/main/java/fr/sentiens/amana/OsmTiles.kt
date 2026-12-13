package fr.sentiens.amana

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.LruCache
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors

/**
 * The map tiles of OpenStreetMap (© OpenStreetMap contributors, ODbL), for the places screen.
 *
 * Following the tile usage policy (operations.osmfoundation.org/policies/tiles): the app says what
 * it is in the User-Agent, at most two downloads run at a time, every tile is kept on the phone
 * for two weeks before it is asked again, and the attribution is shown on the map. Only the
 * tiles in view are ever asked for; what is asked is the area looked at (never the pictures, nor
 * who owns them).
 */
object OsmTiles {
    const val MAX_ZOOM = 19
    private const val KEEP_MS = 14L * 24 * 3600 * 1000

    private val mem = object : LruCache<String, Bitmap>(24 * 1024) {
        override fun sizeOf(key: String, value: Bitmap) = value.byteCount / 1024
    }
    private val pool = Executors.newFixedThreadPool(2)
    private val asked = HashSet<String>()
    /** Tiles the server did not have, or that could not be had just now: not asked again for a minute. */
    private val failed = HashMap<String, Long>()
    @Volatile private var agent: String? = null

    private fun key(z: Int, x: Int, y: Int) = "$z/$x/$y"

    /** The tile if it is in memory; otherwise it is read from the disk or downloaded, and `arrived` is called (on any thread) when it is there. */
    fun get(ctx: Context, z: Int, x: Int, y: Int, arrived: () -> Unit): Bitmap? {
        val k = key(z, x, y)
        mem.get(k)?.let { return it }
        synchronized(asked) {
            if ((failed[k] ?: 0L) > System.currentTimeMillis() - 60_000) return null
            if (!asked.add(k)) return null
        }
        val app = ctx.applicationContext
        pool.execute {
            try {
                val bitmap = fromDisk(app, k) ?: download(app, z, x, y, k)
                if (bitmap != null) { mem.put(k, bitmap); arrived() }
                else synchronized(asked) { failed[k] = System.currentTimeMillis() }
            } finally { synchronized(asked) { asked.remove(k) } }
        }
        return null
    }

    /** What is in memory already, without asking for anything: a coarser tile to show while the right one comes. */
    fun peek(z: Int, x: Int, y: Int): Bitmap? = mem.get(key(z, x, y))

    private fun file(ctx: Context, k: String) = File(ctx.cacheDir, "osm/$k.png")

    private fun fromDisk(ctx: Context, k: String): Bitmap? {
        val f = file(ctx, k)
        if (!f.isFile || System.currentTimeMillis() - f.lastModified() > KEEP_MS) return null
        return decode(f.readBytes()) ?: run { f.delete(); null }
    }

    private fun decode(b: ByteArray): Bitmap? =
        BitmapFactory.decodeByteArray(b, 0, b.size, BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.RGB_565 })

    private fun userAgent(ctx: Context): String = agent ?: run {
        val v = runCatching { ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName }.getOrNull() ?: "0"
        "Amana/$v (Android; +https://github.com/lmolinier/amana)".also { agent = it }
    }

    private fun download(ctx: Context, z: Int, x: Int, y: Int, k: String): Bitmap? = try {
        val c = URL("https://tile.openstreetmap.org/$z/$x/$y.png").openConnection() as HttpURLConnection
        c.connectTimeout = 8000; c.readTimeout = 10000
        c.setRequestProperty("User-Agent", userAgent(ctx))
        if (c.responseCode != 200) { c.disconnect(); null }
        else {
            val bytes = c.inputStream.use { it.readBytes() }
            c.disconnect()
            decode(bytes)?.also {
                val f = file(ctx, k)
                f.parentFile?.mkdirs()
                File(f.path + ".part").apply { writeBytes(bytes); renameTo(f) }
                trimSometimes(ctx)
            }
        }
    } catch (_: Exception) { null }

    private var lastTrim = 0L
    private fun trimSometimes(ctx: Context) {
        val now = System.currentTimeMillis()
        if (now - lastTrim < 120_000) return
        lastTrim = now
        val files = File(ctx.cacheDir, "osm").walkTopDown().filter { it.isFile && !it.name.endsWith(".part") }.map { it to it.lastModified() }.toList()
            .sortedByDescending { it.second }
        val limit = CacheSettings.limit(ctx, CacheSettings.Kind.MAPS)
        var total = 0L
        files.forEach { (f, _) -> total += f.length(); if (total > limit) f.delete() }
    }
}
