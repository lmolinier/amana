package fr.sentiens.amana.gallery

import fr.sentiens.amana.backup.*
import fr.sentiens.amana.ui.*
import android.content.ContentUris
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import android.net.Uri
import android.provider.MediaStore
import java.io.File
import java.util.concurrent.ConcurrentHashMap

/**
 * Which file of this phone is the copy of which picture of the node. Most of the pictures of a
 * library were backed up from this phone and are still on it: showing that file costs nothing,
 * downloading the node's costs the network and the cache.
 *
 * The correspondence is the hash of the content, the one the node gives each file (`content_hash`):
 *  - the backup records it for each file it sends (the node says the hash in its reply);
 *  - a picture that was backed up before, or by another phone, is looked for when it is opened:
 *    the files of the phone with the same size are hashed (there are few) and the one with the same
 *    hash is kept.
 * A file is trusted only while it is still there with the same size: the hash is not read again.
 * Kept per account (each has its own node, its own files).
 */
object LocalCopies {
    private class Db(ctx: Context, account: String) : SQLiteOpenHelper(ctx.applicationContext, "local-copies-$account.db", null, 1) {
        override fun onCreate(db: SQLiteDatabase) {
            db.execSQL("CREATE TABLE copies(hash TEXT PRIMARY KEY, uri TEXT NOT NULL, size INTEGER NOT NULL)")
        }
        override fun onUpgrade(db: SQLiteDatabase, old: Int, new: Int) {}
    }

    private val dbs = ConcurrentHashMap<String, Db>()
    private fun db(ctx: Context, account: String) = dbs.getOrPut(account) { Db(ctx, account) }

    /** The pictures looked for in vain in this run (not looked for again until the app restarts). */
    private val absent = ConcurrentHashMap.newKeySet<String>()

    /** Notes that `uri` (a file of this phone) holds the content `hash`, `size` bytes. */
    fun record(ctx: Context, account: String, hash: String, uri: Uri, size: Long) {
        if (account.isEmpty() || hash.isEmpty()) return
        runCatching {
            db(ctx, account).writableDatabase.execSQL("INSERT OR REPLACE INTO copies(hash, uri, size) VALUES (?, ?, ?)", arrayOf<Any>(hash, uri.toString(), size))
            absent.remove("$account/$hash")
        }.onFailure { android.util.Log.w("LocalCopies", "a local copy could not be recorded", it) }
    }

    /** Several at once, in one transaction (a batch of the backup). */
    fun recordAll(ctx: Context, account: String, copies: List<Triple<String, Uri, Long>>) {
        if (account.isEmpty() || copies.isEmpty()) return
        runCatching {
            val d = db(ctx, account).writableDatabase
            d.beginTransaction()
            try {
                copies.forEach { (hash, uri, size) -> d.execSQL("INSERT OR REPLACE INTO copies(hash, uri, size) VALUES (?, ?, ?)", arrayOf<Any>(hash, uri.toString(), size)) }
                d.setTransactionSuccessful()
            } finally { d.endTransaction() }
            copies.forEach { absent.remove("$account/${it.first}") }
        }
    }

    /** How many pictures are known to be on this phone. */
    fun count(ctx: Context, account: String): Int = runCatching {
        db(ctx, account).readableDatabase.rawQuery("SELECT COUNT(*) FROM copies", null).use { if (it.moveToFirst()) it.getInt(0) else 0 }
    }.getOrDefault(0)

    /** Forgets everything about an account (it is logged out), or the matches only ([count] goes back to 0). */
    fun forget(ctx: Context, account: String) {
        dbs.remove(account)?.close()
        ctx.applicationContext.deleteDatabase("local-copies-$account.db")
        absent.removeAll { it.startsWith("$account/") }
    }

    /** The file of this phone that holds the picture, or null (not here, not readable, changed since). */
    fun find(ctx: Context, account: String, photo: Photo): File? {
        if (!CacheSettings.useLocal(ctx) || !PhotoSync.hasPermission(ctx)) return null
        val known = known(ctx, account, photo)
        if (known != null) return known
        if (absent.size > MAX_ABSENT) absent.clear() // only a memory of misses: a miss is looked for again
        if (!absent.add("$account/${photo.hash}")) return null
        val found = search(ctx, account, photo) ?: return null
        absent.remove("$account/${photo.hash}")
        return found
    }

    /** What the table says, if the file is still there and the size is the same. */
    private fun known(ctx: Context, account: String, photo: Photo): File? {
        val uri = runCatching {
            db(ctx, account).readableDatabase.rawQuery("SELECT uri FROM copies WHERE hash = ?", arrayOf(photo.hash)).use { if (it.moveToFirst()) Uri.parse(it.getString(0)) else null }
        }.getOrNull() ?: return null
        val file = fileOf(ctx, uri)
        if (file != null && file.length() == photo.size) return file
        // Gone, moved off the phone's media, or edited: the row is wrong.
        runCatching { db(ctx, account).writableDatabase.execSQL("DELETE FROM copies WHERE hash = ?", arrayOf(photo.hash)) }
        return null
    }

    /** The files of the phone of the same size, hashed one after the other until one has the hash. */
    private fun search(ctx: Context, account: String, photo: Photo): File? {
        val candidates = ArrayList<Pair<Uri, File>>()
        val collection = MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL)
        runCatching {
            ctx.contentResolver.query(
                collection, arrayOf(MediaStore.MediaColumns._ID, MediaStore.MediaColumns.DATA, MediaStore.MediaColumns.DISPLAY_NAME),
                "${MediaStore.MediaColumns.SIZE} = ? AND ${MediaStore.Files.FileColumns.MEDIA_TYPE} IN (?, ?)",
                arrayOf(photo.size.toString(), MediaStore.Files.FileColumns.MEDIA_TYPE_IMAGE.toString(), MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO.toString()),
                null,
            )?.use { c ->
                while (c.moveToNext() && candidates.size < MAX_CANDIDATES) {
                    val path = c.getString(1) ?: continue
                    candidates += ContentUris.withAppendedId(collection, c.getLong(0)) to File(path)
                }
            }
        }
        // The file with the same name first: it is almost always the one.
        val stem = photo.name.substringBeforeLast('.')
        candidates.sortBy { if (it.second.name.substringBeforeLast('.') == stem) 0 else 1 }
        for ((uri, file) in candidates) {
            if (!file.canRead() || file.length() != photo.size) continue
            val hash = runCatching { uniffi.amana_ffi.hashFile(file.path) }.getOrNull() ?: continue
            if (hash == photo.hash) {
                record(ctx, account, photo.hash, uri, photo.size)
                return file
            }
        }
        return null
    }

    private fun fileOf(ctx: Context, uri: Uri): File? = runCatching {
        ctx.contentResolver.query(uri, arrayOf(MediaStore.MediaColumns.DATA), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0)?.let(::File)?.takeIf { it.canRead() } else null
        }
    }.getOrNull()

    private const val MAX_CANDIDATES = 8
    private const val MAX_ABSENT = 5_000
}
