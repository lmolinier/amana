package fr.sentiens.amana

import android.util.Size
import android.provider.MediaStore
import android.os.Build
import android.content.ContentUris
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
 * thumbnails and descriptions (made by the node, asked for by the hash of the content), and the
 * albums in `.albums/<id>.json` (small files of the space).
 */
/** The folder older nodes kept thumbnails in: still hidden from the file browser. */
const val THUMBNAILS = ".thumbnails"
const val ALBUMS = ".albums"
private val PICTURES = setOf("jpg", "jpeg", "png", "gif", "webp", "bmp")

fun isPicture(name: String) = name.substringAfterLast('.', "").lowercase() in PICTURES

fun isReserved(path: String) = path.substringBefore('/') in setOf(THUMBNAILS, ".sheets", ".index", ALBUMS)

/** The pictures the node converts to make a thumbnail (its own list is in `media.rs`): the phone may not decode them full size. */
private val CONVERTED_EXTENSIONS = setOf("heic", "heif", "hif", "avif", "tif", "tiff")

/** What the gallery lists: the pictures, the converted ones and the videos (shown with the picture the node made of them). */
fun isGalleryMedia(name: String): Boolean {
    val ext = name.substringAfterLast('.', "").lowercase()
    return ext in PICTURES || ext in CONVERTED_EXTENSIONS || ext in VIDEO_EXTENSIONS
}

private val BACKUP_MONTH = Regex("(?:^|/)(\\d{4})/(\\d{2})/")

/** The extensions of the videos the node makes thumbnails of (its own list is in `media.rs`). */
private val VIDEO_EXTENSIONS = setOf("mp4", "m4v", "mov", "mkv", "webm", "avi", "3gp", "3g2", "mts", "m2ts", "mpg", "mpeg")

/** The date a camera puts in a file name: `PXL_20261201_141559867.jpg`, `IMG_20261201_141559.jpg`, `20261201-141559.mp4`. */
private val NAME_DATE = Regex("(?:^|[^0-9])((?:19|20)\\d{2})(0[1-9]|1[0-2])(0[1-9]|[12]\\d|3[01])[_-]?([01]\\d|2[0-3])([0-5]\\d)([0-5]\\d)")

data class Photo(val path: String, val size: Long, val modified: Long, val hash: String, val exif: Long = 0) {
    val name get() = path.substringAfterLast('/')
    /** A video: shown with its picture, played by the system rather than looked at here. */
    val video: Boolean = path.substringAfterLast('.', "").lowercase() in VIDEO_EXTENSIONS
    /** The hash as it is written in file names. Worked out once: the grid asks for it at each bind. */
    val stem: String = hash.filter { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' }

    /**
     * When it was taken, as `YYYYMMDDHHMMSS`, for ordering: the camera's date (EXIF, from the `facts`
     * index of the node), else a date found in the name the camera gave the file, else the file
     * date, the least reliable (it is when the backup sent it: a video filmed on the 1st and sent
     * late would come before the pictures of the 9th).
     */
    val taken: Long = exif.takeIf { it > 0 } ?: NAME_DATE.find(name)?.groupValues?.let { g -> (g[1] + g[2] + g[3] + g[4] + g[5] + g[6]).toLong() }
        ?: Calendar.getInstance().apply { timeInMillis = modified * 1000 }.let {
            (((it.get(Calendar.YEAR) * 100L + it.get(Calendar.MONTH) + 1) * 100 + it.get(Calendar.DAY_OF_MONTH)) * 100 + it.get(Calendar.HOUR_OF_DAY)) * 10000 +
                it.get(Calendar.MINUTE) * 100 + it.get(Calendar.SECOND)
        }

    /**
     * Year and month it belongs to: the folders of the photo backup (`album/2026/05/…`), else the
     * date it was taken. Worked out once: a library of tens of thousands of pictures is sorted and
     * grouped by it at each redraw.
     */
    val month: Int = BACKUP_MONTH.find(path)?.let { it.groupValues[1].toInt() * 100 + it.groupValues[2].toInt() }
        ?: (taken / 100_000_000).toInt()
}

fun monthLabel(month: Int): String {
    val c = Calendar.getInstance().apply { set(month / 100, month % 100 - 1, 1) }
    return (c.getDisplayName(Calendar.MONTH, Calendar.LONG, Locale.getDefault()) ?: "") + " " + (month / 100)
}

data class Album(
    val id: String, val name: String, val created: Long, val cover: String?, val items: List<String>,
    /** A person, not a file of the space: where the face is in the cover (x, y, width, height as fractions)… */
    val focus: List<Float>? = null,
    /** …and the keys of its faces in each picture (by hash of the picture), for the corrections. */
    val faces: Map<String, List<String>> = emptyMap(),
    /** The face of the person in each of its pictures (by hash), to centre the picture on it. */
    val focusIn: Map<String, List<Float>> = emptyMap(),
    /** The key of its surest face: names the person in a correction. */
    val face: String? = null,
    /** A person somebody gave a name to (else [name] is only a number). */
    val named: Boolean = false,
) {
    fun json() = JSONObject()
        .put("name", name).put("created", created).put("cover", cover ?: JSONObject.NULL)
        .put("items", JSONArray(items)).toString()
}

object Library {
    /**
     * The date each picture was taken, from the `facts` index (`{"t":"2026-06-14T12:00:00",…}`), by
     * the picture's hash. Empty when the node has no such index (an older one) or cannot be asked:
     * the pictures are then ordered by the date in their name, else by their file date.
     */
    private fun takenDates(c: AmanaClient, space: String): Map<String, Long> = runCatching {
        c.indexRecords(space, "facts").mapNotNull { r ->
            val t = org.json.JSONObject(String(r.body, Charsets.UTF_8)).optString("t")
            val digits = t.filter { it.isDigit() }.take(14).padEnd(14, '0')
            if (t.length < 10 || digits.length != 14) null else r.hash.filter { it.isLetterOrDigit() } to digits.toLong()
        }.toMap()
    }.onFailure { android.util.Log.w("Library", "the taken dates of $space could not be read", it) }.getOrDefault(emptyMap())

    fun photos(c: AmanaClient, space: String): List<Photo> {
        val taken = takenDates(c, space)
        return c.pictures(space)
            .filter { isGalleryMedia(it.path) && !isReserved(it.path) }
            .map { Photo(it.path, it.size.toLong(), it.modified.toLong(), it.contentHash, taken[it.contentHash.filter { ch -> ch.isLetterOrDigit() }] ?: 0) }
            .sortedWith(compareByDescending<Photo> { it.month }.thenByDescending { it.taken }.thenByDescending { it.path })
    }

    /**
     * Deletes pictures, four at a time (each is a round trip to the node). A picture that cannot be
     * deleted does not stop the others: the first error is raised once all have been tried.
     */
    fun deleteAll(c: AmanaClient, space: String, paths: List<String>) {
        val results = paths.map { p -> Background.parallel.submit { c.delete(space, p) } }
        var first: Throwable? = null
        for (r in results) try { r.get() } catch (e: java.util.concurrent.ExecutionException) { if (first == null) first = e.cause ?: e }
        first?.let { throw it }
    }

    /**
     * The `count` pictures modified last, newest first. The node picks them; a node that does not
     * know the request (an older one) sends its whole list, from which they are taken.
     */
    fun recent(c: AmanaClient, space: String, count: Int): List<Photo> = try {
        c.picturesRecent(space, count.toUInt()).map { Photo(it.path, it.size.toLong(), it.modified.toLong(), it.contentHash) }
    } catch (e: AmanaException.Other) {
        photos(c, space).sortedByDescending { it.modified }.take(count)
    }

    /** Prefix of the ids of the persons, which are shown like albums but are not files of the space. */
    const val PERSON = "person:"

    /**
     * The persons of a space, as the node's `faces` index, the grouping of its vectors and what was
     * corrected give them: one pseudo-album each (see [Album.face]), the biggest first, with the
     * pictures they are in (in the order of `photos`). The cover is a recent picture of the person
     * with a sure face, and [Album.focus] says where the face is in it. Empty when the node has no
     * such index.
     */
    fun people(c: AmanaClient, space: String, photos: List<Photo>, limit: Int, name: (Int) -> String): List<Album> {
        val byStem = photos.associateBy { it.stem }
        return c.people(space, MIN_FACES.toUInt(), limit.toUInt()).mapIndexedNotNull { i, person ->
            val here = person.faces.mapNotNull { f -> byStem[f.picture.filter { it.isLetterOrDigit() }]?.let { it to f } }
            if (here.isEmpty()) return@mapIndexedNotNull null
            val sure = here.filter { it.second.score >= SURE_FACE }.ifEmpty { here }
            val (coverPhoto, coverFace) = sure.maxByOrNull { it.first.taken } ?: here.first()
            val inside = here.map { it.first.stem }.toSet()
            Album(
                "$PERSON${person.faces.first().key}", person.name ?: name(i + 1), 0, coverPhoto.hash,
                photos.filter { it.stem in inside }.map { it.hash },
                focus = listOf(coverFace.x, coverFace.y, coverFace.width, coverFace.height),
                faces = here.groupBy({ it.first.hash }, { it.second.key }),
                focusIn = here.groupBy({ it.first.hash }, { it.second }).mapValues { (_, fs) ->
                    fs.maxBy { it.score }.let { listOf(it.x, it.y, it.width, it.height) }
                },
                face = person.faces.first().key,
                named = person.name != null,
            )
        }
    }

    /** Names the person `face` is in (empty: takes the name away). */
    fun nameFace(c: AmanaClient, space: String, face: String, name: String) = c.peopleName(space, face, name)

    /** One person of the persons `a` and `b` are in. */
    fun mergeFaces(c: AmanaClient, space: String, a: String, b: String) = c.peopleMerge(space, a, b)

    /** Puts faces in the person `to` is in, or in nobody's (`null`). */
    fun moveFaces(c: AmanaClient, space: String, faces: List<String>, to: String?) = faces.forEach { c.peopleMove(space, it, to) }

    /** A face counts for the cover from this score of the detector. */
    private const val SURE_FACE = 0.9f

    /** A person is at least this many faces: a face seen once or twice is more often a mistake than somebody. */
    private const val MIN_FACES = 3

    /** Where the pictures were taken, as the node worked it out (the `places` index): those with a position. */
    fun places(c: AmanaClient, space: String): List<Spot> =
        c.indexRecords(space, "places").mapNotNull { r ->
            runCatching {
                val j = org.json.JSONObject(String(r.body, Charsets.UTF_8))
                Spot(r.hash.filter { it.isLetterOrDigit() }, j.getDouble("lat"), j.getDouble("lon"))
            }.getOrNull()
        }

    /** The place names of each space of each account, by "account/space". */
    private val placeNames = java.util.concurrent.ConcurrentHashMap<String, Map<String, String>>()
    /** When the `geo` index of a space could not be read: it is not asked again for a minute (a swipe through pictures asks for each). */
    private val placesFailedAt = java.util.concurrent.ConcurrentHashMap<String, Long>()
    private const val PLACES_RETRY_MS = 60_000L

    /** The name of the place a picture was taken (the node's `geo` index, read once per space): "Montrouge, FR", or null. */
    fun placeName(c: AmanaClient, account: String, space: String, stem: String): String? {
        val key = "$account/$space"
        placeNames[key]?.let { return it[stem] }
        if (System.currentTimeMillis() - (placesFailedAt[key] ?: 0L) < PLACES_RETRY_MS) return null
        val names = runCatching {
            c.indexRecords(space, "geo").mapNotNull { r ->
                runCatching {
                    val j = org.json.JSONObject(String(r.body, Charsets.UTF_8))
                    val city = j.getString("c")
                    r.hash.filter { it.isLetterOrDigit() } to listOf(city, j.optString("k")).filter { it.isNotEmpty() }.joinToString(", ")
                }.getOrNull()
            }.toMap()
        }.onFailure { android.util.Log.w("Library", "the places of $space could not be read", it) }.getOrNull()
        if (names == null) { placesFailedAt[key] = System.currentTimeMillis(); return null }
        placeNames[key] = names
        return names[stem]
    }

    /** The albums: each is a small file of its own, read four at a time (a round trip each). */
    fun albums(ctx: Context, c: AmanaClient, space: String): List<Album> {
        val files = try { c.list(space, ALBUMS) } catch (e: AmanaException.NotFound) { return emptyList() }
        return files.filter { !it.isDir && it.name.endsWith(".json") }
            .map { f -> Background.parallel.submit<Album?> {
                runCatching { parse(ctx, f.name.removeSuffix(".json"), read(ctx, c, space, "$ALBUMS/${f.name}")) }
                    .onFailure { android.util.Log.w("Library", "the album ${f.name} of $space could not be read", it) }.getOrNull()
            } }
            .mapNotNull { it.get() }
            .sortedBy { it.name.lowercase() }
    }

    // What the last load found, kept on disk: the gallery opens on it at once, and the node is asked
    // for what changed meanwhile.

    private fun cacheFile(ctx: Context, account: String, space: String, kind: String) =
        File(ctx.filesDir, "gallery/$account/${space.replace('/', '_')}.$kind.json")

    /** The pictures of the space: the copy kept on the phone, else the node's list (which is then kept). */
    fun photosCached(ctx: Context, c: AmanaClient, account: String, space: String): List<Photo> =
        cachedPhotos(ctx, account, space) ?: photos(c, space).also { storePhotos(ctx, account, space, it) }

    fun cachedPhotos(ctx: Context, account: String, space: String): List<Photo>? = runCatching {
        val rows = JSONArray(cacheFile(ctx, account, space, "photos").readText())
        (0 until rows.length()).map { val r = rows.getJSONArray(it); Photo(r.getString(0), r.getLong(1), r.getLong(2), r.getString(3), r.optLong(4, 0)) }
    }.getOrNull()

    fun storePhotos(ctx: Context, account: String, space: String, photos: List<Photo>) = runCatching {
        val rows = JSONArray()
        photos.forEach { rows.put(JSONArray().put(it.path).put(it.size).put(it.modified).put(it.hash).put(it.exif)) }
        cacheFile(ctx, account, space, "photos").writeAtomic(rows.toString())
    }

    fun cachedAlbums(ctx: Context, account: String, space: String): List<Album>? = runCatching {
        val rows = JSONArray(cacheFile(ctx, account, space, "albums").readText())
        (0 until rows.length()).map { val o = rows.getJSONObject(it); parse(ctx, o.getString("id"), o.getString("body").toByteArray()) }
    }.getOrNull()

    fun storeAlbums(ctx: Context, account: String, space: String, albums: List<Album>) = runCatching {
        val rows = JSONArray()
        albums.forEach { rows.put(JSONObject().put("id", it.id).put("body", it.json())) }
        cacheFile(ctx, account, space, "albums").writeAtomic(rows.toString())
    }

    /** The account left the phone: what its gallery kept goes too. */
    fun forget(ctx: Context, account: String) {
        File(ctx.filesDir, "gallery/$account").deleteRecursively()
        Thumbs.forgetAccount(ctx, account)
        LocalCopies.forget(ctx, account)
        CurrentSpace.forget(ctx, account)
        placeNames.keys.removeAll { it.startsWith("$account/") }
        placesFailedAt.keys.removeAll { it.startsWith("$account/") }
    }

    private fun parse(ctx: Context, id: String, bytes: ByteArray): Album {
        val json = JSONObject(String(bytes))
        val items = json.optJSONArray("items") ?: JSONArray()
        return Album(
            id,
            if (json.isNull("name")) ctx.s(R.string.backup_album_untitled) else json.optString("name", "").ifEmpty { ctx.s(R.string.backup_album_untitled) },
            json.optLong("created"),
            json.optString("cover").takeIf { it.isNotEmpty() && !json.isNull("cover") },
            // As the web does: what is not a string is ignored, the album is kept.
            (0 until items.length()).mapNotNull { items.optString(it, "").takeIf { s -> s.isNotEmpty() } },
        )
    }

    /**
     * Changes an album from what the node has *now*, not from what the screen showed: the web
     * interface or another phone may have changed it since, and writing back a stale copy would
     * undo their change. (Two changes at the very same moment can still cross.)
     */
    fun update(ctx: Context, c: AmanaClient, space: String, id: String, change: (Album) -> Album) {
        val fresh = parse(ctx, id, read(ctx, c, space, "$ALBUMS/$id.json"))
        save(ctx, c, space, change(fresh))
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
        runCatching {
            // The node keeps the description in its thumbnail sheets, and gives it on request.
            c.pictureMeta(space, stem)?.let { JSONObject(String(it)) }
        }.getOrNull()
}

/**
 * The thumbnail the phone itself has of a picture it just backed up. The node makes its own later
 * (it has thousands to make after a first backup); this one is there at once. Found by name and
 * size in the gallery; `otherwise` runs, on the main thread, when the phone has no such picture.
 */
object LocalThumbs {
    private val pool = Executors.newFixedThreadPool(2)

    fun load(ctx: Context, name: String, size: Long, into: ImageView, otherwise: () -> Unit) {
        val key = "phone/$name/$size"
        into.tag = key
        val app = ctx.applicationContext
        pool.execute {
            val bitmap = runCatching { find(app, name, size) }.getOrNull()
            into.post {
                if (into.tag != key) return@post
                if (bitmap != null) into.setImageBitmap(bitmap) else otherwise()
            }
        }
    }

    private fun find(ctx: Context, name: String, size: Long): Bitmap? {
        for (base in listOf(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, MediaStore.Video.Media.EXTERNAL_CONTENT_URI)) {
            val id = ctx.contentResolver.query(
                base, arrayOf(MediaStore.MediaColumns._ID),
                "${MediaStore.MediaColumns.DISPLAY_NAME} = ? AND ${MediaStore.MediaColumns.SIZE} = ?",
                arrayOf(name, size.toString()), null,
            )?.use { if (it.moveToFirst()) it.getLong(0) else null } ?: continue
            val uri = ContentUris.withAppendedId(base, id)
            return if (Build.VERSION.SDK_INT >= 29) ctx.contentResolver.loadThumbnail(uri, Size(256, 256), null)
            else if (base == MediaStore.Images.Media.EXTERNAL_CONTENT_URI)
                @Suppress("DEPRECATION") MediaStore.Images.Thumbnails.getThumbnail(ctx.contentResolver, id, MediaStore.Images.Thumbnails.MINI_KIND, null)
            else null
        }
        return null
    }
}

/** Shares a file of a space with the app the person picks (messages, mail…), through the documents provider. */
fun shareWithSystem(ctx: android.app.Activity, space: String, path: String) {
    val mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(path.substringAfterLast('.', "").lowercase()) ?: "*/*"
    val uri = android.provider.DocumentsContract.buildDocumentUri(AmanaDocumentsProvider.AUTHORITY, "$space/$path")
    val send = android.content.Intent(android.content.Intent.ACTION_SEND).setType(mime)
        .putExtra(android.content.Intent.EXTRA_STREAM, uri)
        .addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION)
    send.clipData = android.content.ClipData.newRawUri(path.substringAfterLast('/'), uri)
    runCatching { ctx.startActivity(android.content.Intent.createChooser(send, ctx.s(R.string.share_title))) }
        .onFailure { ctx.toast(ctx.s(R.string.files_no_app)) }
}

/** Opens a file of a space in the app the system picks for it (a video player…), through the documents provider. */
fun openWithSystem(ctx: android.app.Activity, space: String, path: String) {
    val mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(path.substringAfterLast('.', "").lowercase()) ?: "*/*"
    val uri = android.provider.DocumentsContract.buildDocumentUri(AmanaDocumentsProvider.AUTHORITY, "$space/$path")
    ctx.toast(ctx.s(R.string.files_opening, path.substringAfterLast('/')))
    runCatching {
        ctx.startActivity(android.content.Intent.createChooser(
            android.content.Intent(android.content.Intent.ACTION_VIEW).setDataAndType(uri, mime).addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION), null))
    }.onFailure { ctx.toast(ctx.s(R.string.files_no_app)) }
}
