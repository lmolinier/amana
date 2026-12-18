package fr.sentiens.amana.backup

import fr.sentiens.amana.*
import fr.sentiens.amana.core.*
import android.content.Context
import android.net.Uri
import android.os.Build
import android.provider.MediaStore

/**
 * What the phone's media store says about the pictures and videos the backup reads: the folders
 * they are in, a few of each, how many there are and how many wait for the next pass.
 */
object PhotoMedia {
    /** A recent picture or video of a folder, to show what it holds. */
    class Sample(val id: Long, val video: Boolean, val uri: Uri)

    /** The newest [n] files of a folder (pictures and videos together). */
    fun samples(c: Context, folder: String, n: Int = 4): List<Sample> {
        val found = ArrayList<Triple<Long, Boolean, Long>>() // date, video, id
        try {
            for ((video, base) in listOf(false to MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true to MediaStore.Video.Media.EXTERNAL_CONTENT_URI)) {
                c.contentResolver.query(
                    base, arrayOf(MediaStore.MediaColumns._ID, MediaStore.MediaColumns.DATE_ADDED),
                    "${MediaStore.Images.Media.BUCKET_ID} = ?", arrayOf(folder), "${MediaStore.MediaColumns.DATE_ADDED} DESC",
                )?.use { cur -> var k = 0; while (k++ < n && cur.moveToNext()) found += Triple(cur.getLong(1), video, cur.getLong(0)) }
            }
        } catch (_: SecurityException) { return emptyList() }
        return found.sortedByDescending { it.first }.take(n).map { (_, video, id) ->
            Sample(id, video, android.content.ContentUris.withAppendedId(if (video) MediaStore.Video.Media.EXTERNAL_CONTENT_URI else MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id))
        }
    }

    /** A small picture of a sample, or null; off the main thread. */
    @Suppress("DEPRECATION")
    fun thumbnail(c: Context, sample: Sample, px: Int): android.graphics.Bitmap? = try {
        if (android.os.Build.VERSION.SDK_INT >= 29) c.contentResolver.loadThumbnail(sample.uri, android.util.Size(px, px), null)
        else if (sample.video) MediaStore.Video.Thumbnails.getThumbnail(c.contentResolver, sample.id, MediaStore.Video.Thumbnails.MINI_KIND, null)
        else MediaStore.Images.Thumbnails.getThumbnail(c.contentResolver, sample.id, MediaStore.Images.Thumbnails.MINI_KIND, null)
    } catch (_: Exception) { null }

    /** The SQL that keeps the chosen folders (empty when all are taken), and its arguments. */
    private fun folderClause(settings: PhotoSettings): Pair<String, Array<String>> {
        val chosen = settings.folders ?: return "" to emptyArray()
        if (chosen.isEmpty()) return " AND 0" to emptyArray()
        return " AND ${MediaStore.Images.Media.BUCKET_ID} IN (${chosen.joinToString(",") { "?" }})" to chosen.map { it.first }.toTypedArray()
    }

    /** A folder of the phone with pictures or videos: its id, its name, how many files it holds. */
    class Folder(val id: String, val name: String, val count: Int)

    /** The folders of the phone, the largest first; empty without permission. */
    fun folders(c: Context): List<Folder> {
        if (!PhotoSync.hasPermission(c)) return emptyList()
        val names = LinkedHashMap<String, String>()
        val counts = HashMap<String, Int>()
        val bases = listOf(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, MediaStore.Video.Media.EXTERNAL_CONTENT_URI)
        try {
            for (base in bases) {
                c.contentResolver.query(base, arrayOf(MediaStore.Images.Media.BUCKET_ID, MediaStore.Images.Media.BUCKET_DISPLAY_NAME), null, null, null)?.use { cur ->
                    while (cur.moveToNext()) {
                        val id = cur.getString(0) ?: continue
                        names.putIfAbsent(id, cur.getString(1) ?: "Other")
                        counts[id] = (counts[id] ?: 0) + 1
                    }
                }
            }
        } catch (_: SecurityException) { return emptyList() }
        return names.map { (id, name) -> Folder(id, name, counts[id] ?: 0) }.sortedByDescending { it.count }
    }

    /** The photos and videos of the phone, past the progress mark: those a pass has yet to look at. */
    internal fun query(c: Context, settings: PhotoSettings, collection: String, base: Uri): List<PhotoWorker.Item> {
        val projection = arrayOf(
            MediaStore.MediaColumns._ID, MediaStore.MediaColumns.DATE_ADDED, MediaStore.MediaColumns.DISPLAY_NAME,
            MediaStore.MediaColumns.SIZE, MediaStore.MediaColumns.DATE_TAKEN, MediaStore.MediaColumns.BUCKET_DISPLAY_NAME,
        )
        val items = ArrayList<PhotoWorker.Item>()
        val (selection, args) = pendingClause(settings, collection)
        c.contentResolver.query(
            base, projection, selection, args,
            "${MediaStore.MediaColumns.DATE_ADDED} ASC, ${MediaStore.MediaColumns._ID} ASC",
        )?.use { cursor ->
            while (cursor.moveToNext()) {
                val id = cursor.getLong(0)
                val added = cursor.getLong(1)
                val taken = cursor.getLong(4).takeIf { it > 0 } ?: (added * 1000)
                items += PhotoWorker.Item(
                    id, added, cursor.getString(2) ?: "$id", cursor.getLong(3), taken,
                    cursor.getString(5) ?: "Other", android.content.ContentUris.withAppendedId(base, id),
                )
            }
        }
        return items
    }

    /** What selects the files after the progress mark of a collection, in the folders chosen. */
    private fun pendingClause(settings: PhotoSettings, collection: String): Pair<String, Array<String>> {
        val (markAdded, markId) = settings.mark(collection)
        val (inFolders, folderArgs) = folderClause(settings)
        return "(${MediaStore.MediaColumns.DATE_ADDED} > ? OR (${MediaStore.MediaColumns.DATE_ADDED} = ? AND ${MediaStore.MediaColumns._ID} > ?))$inFolders" to
            (arrayOf("$markAdded", "$markAdded", "$markId") + folderArgs)
    }

    /** How many files wait for the next pass; -1 when the phone's photos cannot be read (no permission). */
    fun pending(c: Context, account: String): Int = counts(c, account)?.second ?: -1

    /** (photos and videos on the phone, those that wait for the next pass); null without permission. */
    fun counts(c: Context, account: String): Pair<Int, Int>? {
        if (!PhotoSync.hasPermission(c)) return null
        val s = PhotoSettings(c, account)
        return try {
            val collections = listOf("images" to MediaStore.Images.Media.EXTERNAL_CONTENT_URI, "video" to MediaStore.Video.Media.EXTERNAL_CONTENT_URI)
            var total = 0
            var waiting = 0
            for ((name, base) in collections) {
                val (inFolders, folderArgs) = folderClause(s)
                c.contentResolver.query(base, arrayOf(MediaStore.MediaColumns._ID), inFolders.removePrefix(" AND ").ifEmpty { null }, folderArgs.ifEmpty { null }, null)?.use { total += it.count }
                // Counted by the provider: building the list of every file that waits (with its name,
                // its date, its folder) to take its size is for a first backup of tens of thousands.
                val (selection, args) = pendingClause(s, name)
                c.contentResolver.query(base, arrayOf(MediaStore.MediaColumns._ID), selection, args, null)?.use { waiting += it.count }
            }
            total to waiting
        } catch (_: SecurityException) { null }
    }
}
