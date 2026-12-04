package fr.sentiens.amana

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.graphics.drawable.Drawable
import android.media.ExifInterface
import android.util.LruCache
import android.widget.ImageView
import java.io.File
import java.util.Calendar
import java.util.Collections
import java.util.Locale
import java.util.UUID
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONObject
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.AmanaException

/**
 * What the web gallery shows, read the same way: the pictures of a space (any folder), their
 * thumbnails and descriptions in `.thumbnails/<content hash>.jpg|json` (made by the node), and the
 * albums in `.albums/<id>.json` (small files of the space).
 */
const val THUMBNAILS = ".thumbnails"
const val ALBUMS = ".albums"
private val PICTURES = setOf("jpg", "jpeg", "png", "gif", "webp", "bmp")

fun isPicture(name: String) = name.substringAfterLast('.', "").lowercase() in PICTURES
fun isReserved(path: String) = path.substringBefore('/') in setOf(THUMBNAILS, ALBUMS)

data class Photo(val path: String, val size: Long, val modified: Long, val hash: String) {
    val name get() = path.substringAfterLast('/')
    /** The hash as it is written in file names. */
    val stem get() = hash.filter { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' }

    /** Year and month it belongs to: the folders of the photo backup (`album/2026/05/…`), else the file date. */
    val month: Int
        get() {
            Regex("(?:^|/)(\\d{4})/(\\d{2})/").find(path)?.let { return it.groupValues[1].toInt() * 100 + it.groupValues[2].toInt() }
            val c = Calendar.getInstance().apply { timeInMillis = modified * 1000 }
            return c.get(Calendar.YEAR) * 100 + c.get(Calendar.MONTH) + 1
        }
}

fun monthLabel(month: Int): String {
    val c = Calendar.getInstance().apply { set(month / 100, month % 100 - 1, 1) }
    return (c.getDisplayName(Calendar.MONTH, Calendar.LONG, Locale.getDefault()) ?: "") + " " + (month / 100)
}

data class Album(val id: String, val name: String, val created: Long, val cover: String?, val items: List<String>) {
    fun json() = JSONObject()
        .put("name", name).put("created", created).put("cover", cover ?: JSONObject.NULL)
        .put("items", JSONArray(items)).toString()
}

object Library {
    fun photos(c: AmanaClient, space: String): List<Photo> =
        c.tree(space)
            .filter { isPicture(it.path) && !isReserved(it.path) }
            .map { Photo(it.path, it.size.toLong(), it.modified.toLong(), it.contentHash) }
            .sortedWith(compareByDescending<Photo> { it.month }.thenByDescending { it.modified }.thenByDescending { it.path })

    fun albums(ctx: Context, c: AmanaClient, space: String): List<Album> {
        val files = try { c.list(space, ALBUMS) } catch (e: AmanaException.NotFound) { return emptyList() }
        return files.filter { !it.isDir && it.name.endsWith(".json") }.mapNotNull { f ->
            runCatching {
                val json = JSONObject(String(read(ctx, c, space, "$ALBUMS/${f.name}")))
                val items = json.optJSONArray("items") ?: JSONArray()
                Album(
                    f.name.removeSuffix(".json"),
                    json.optString("name", "").ifEmpty { "Untitled" }.takeUnless { json.isNull("name") } ?: "Untitled",
                    json.optLong("created"),
                    json.optString("cover").takeIf { it.isNotEmpty() && !json.isNull("cover") },
                    // As the web does: what is not a string is ignored, the album is kept.
                    (0 until items.length()).mapNotNull { items.optString(it, "").takeIf { s -> s.isNotEmpty() } },
                )
            }.getOrNull()
        }.sortedBy { it.name.lowercase() }
    }

    fun save(ctx: Context, c: AmanaClient, space: String, album: Album) {
        val tmp = File.createTempFile("album", ".json", ctx.cacheDir)
        try {
            tmp.writeText(album.json())
            c.upload(space, "$ALBUMS/${album.id}.json", tmp.path)
        } finally { tmp.delete() }
    }

    fun create(ctx: Context, c: AmanaClient, space: String, name: String, items: List<String>): Album {
        val album = Album(UUID.randomUUID().toString().take(8), name, System.currentTimeMillis() / 1000, items.firstOrNull(), items)
        save(ctx, c, space, album)
        return album
    }

    fun delete(c: AmanaClient, space: String, album: Album) = c.delete(space, "$ALBUMS/${album.id}.json")

    private fun read(ctx: Context, c: AmanaClient, space: String, path: String): ByteArray {
        val tmp = File.createTempFile("read", ".tmp", ctx.cacheDir)
        try { c.download(space, path, tmp.path); return tmp.readBytes() } finally { tmp.delete() }
    }

    /** The description of a picture (`taken`, `camera`, …), if the node has made one. */
    fun meta(ctx: Context, c: AmanaClient, space: String, stem: String): JSONObject? =
        runCatching { JSONObject(String(read(ctx, c, space, "$THUMBNAILS/$stem.json"))) }.getOrNull()
}

/** Thumbnails: on disk for good (their name is their content), in memory while in use. */
object Thumbs {
    private val mem = object : LruCache<String, Bitmap>((Runtime.getRuntime().maxMemory() / 8 / 1024).toInt()) {
        override fun sizeOf(key: String, value: Bitmap) = value.byteCount / 1024
    }
    private val missing: MutableSet<String> = Collections.synchronizedSet(HashSet())
    private val pool = Executors.newFixedThreadPool(4)

    fun forget(space: String) = missing.removeAll { it.startsWith("$space/") }

    fun load(ctx: Context, space: String, stem: String, into: ImageView, placeholder: Drawable?) {
        val key = "$space/$stem"
        into.tag = key
        mem.get(key)?.let { into.setImageBitmap(it); return }
        into.setImageDrawable(placeholder)
        if (key in missing) return
        val app = ctx.applicationContext
        pool.execute {
            val bitmap = fetch(app, space, stem, key)
            if (bitmap != null) into.post { if (into.tag == key) into.setImageBitmap(bitmap) }
        }
    }

    private fun fetch(ctx: Context, space: String, stem: String, key: String): Bitmap? {
        val file = File(ctx.cacheDir, "thumbs/${space.replace('/', '_')}/$stem.jpg")
        if (!file.exists()) {
            file.parentFile?.mkdirs()
            // The same thumbnail can be asked for by the grid, an album and the viewer at once:
            // each download has its own file, and the first to finish wins.
            val part = File.createTempFile(".$stem", ".part", file.parentFile)
            try {
                Node.client(ctx).download(space, "$THUMBNAILS/$stem.jpg", part.path)
                if (!part.renameTo(file)) part.delete()
            } catch (e: AmanaException.NotFound) {
                part.delete(); missing.add(key); return null
            } catch (e: Exception) {
                part.delete(); return null
            }
        }
        val bitmap = BitmapFactory.decodeFile(file.path)
        if (bitmap == null) file.delete() // damaged: fetched again next time
        return bitmap?.also { mem.put(key, it) }
    }

    /** A picture at screen size, from the original, turned the way the camera meant. */
    fun original(ctx: Context, c: AmanaClient, space: String, photo: Photo, max: Int = 2048): Bitmap? {
        val file = File(ctx.cacheDir, "orig/${photo.stem}")
        if (!file.exists()) {
            file.parentFile?.mkdirs()
            val part = File.createTempFile(".${photo.stem}", ".part", file.parentFile)
            try { c.download(space, photo.path, part.path); if (!part.renameTo(file)) part.delete() } finally { part.delete() }
            trimOriginals(file.parentFile!!)
        }
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        var sample = 1
        while (bounds.outWidth / sample > max * 2 || bounds.outHeight / sample > max * 2) sample *= 2
        val bitmap = BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample }) ?: return null
        val turn = when (runCatching { ExifInterface(file.path).getAttributeInt(ExifInterface.TAG_ORIENTATION, 1) }.getOrDefault(1)) {
            3 -> 180f; 6 -> 90f; 8 -> 270f; else -> 0f
        }
        return if (turn == 0f) bitmap else Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, Matrix().apply { postRotate(turn) }, true)
    }

    /** Keeps the cache of full-size pictures to about 200 MB. */
    private fun trimOriginals(dir: File) {
        val files = dir.listFiles()?.filter { !it.name.endsWith(".part") }?.sortedByDescending { it.lastModified() } ?: return
        var total = 0L
        files.forEach { total += it.length(); if (total > 200L * 1024 * 1024) it.delete() }
    }
}
