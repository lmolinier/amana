package fr.sentiens.amana

import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.TimeUnit
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.AmanaException

/** What the user chose, and what was done: kept in the app's private preferences. */
class PhotoSettings(private val context: Context) {
    private val prefs = context.getSharedPreferences("photosync", Context.MODE_PRIVATE)

    var enabled: Boolean
        get() = prefs.getBoolean("enabled", false)
        set(v) = prefs.edit().putBoolean("enabled", v).apply()
    var space: String
        get() = prefs.getString("space", null) ?: "photos"
        set(v) = prefs.edit().putString("space", v.trim().ifEmpty { "photos" }).apply()
    var wifiOnly: Boolean
        get() = prefs.getBoolean("wifiOnly", true)
        set(v) = prefs.edit().putBoolean("wifiOnly", v).apply()
    var videos: Boolean
        get() = prefs.getBoolean("videos", true)
        set(v) = prefs.edit().putBoolean("videos", v).apply()

    /** Progress per collection: the last (date added, id) uploaded, so a run resumes where it stopped. */
    fun mark(collection: String): Pair<Long, Long> =
        prefs.getLong("$collection.added", 0L) to prefs.getLong("$collection.id", 0L)
    fun setMark(collection: String, added: Long, id: Long) =
        prefs.edit().putLong("$collection.added", added).putLong("$collection.id", id).apply()

    var lastRun: String
        get() = prefs.getString("lastRun", "") ?: ""
        set(v) = prefs.edit().putString("lastRun", v).apply()

    /** Forget the progress: everything is looked at again (what the node has is skipped). */
    fun resetProgress() {
        prefs.edit().remove("images.added").remove("images.id").remove("video.added").remove("video.id").apply()
    }
}

object PhotoSync {
    private const val PERIODIC = "amana-photos-periodic"
    private const val ON_NEW = "amana-photos-on-new"

    fun permissions(): Array<String> =
        if (Build.VERSION.SDK_INT >= 33) arrayOf(android.Manifest.permission.READ_MEDIA_IMAGES, android.Manifest.permission.READ_MEDIA_VIDEO)
        else arrayOf(android.Manifest.permission.READ_EXTERNAL_STORAGE)

    fun hasPermission(c: Context) = permissions().all { c.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }

    private fun constraints(s: PhotoSettings) = Constraints.Builder()
        .setRequiredNetworkType(if (s.wifiOnly) NetworkType.UNMETERED else NetworkType.CONNECTED)
        .setRequiresBatteryNotLow(true)
        .build()

    /** Applies the settings: a periodic pass, and a pass as soon as a new photo shows up. */
    fun apply(c: Context) {
        val wm = WorkManager.getInstance(c)
        val s = PhotoSettings(c)
        if (!s.enabled) {
            wm.cancelUniqueWork(PERIODIC); wm.cancelUniqueWork(ON_NEW); return
        }
        wm.enqueueUniquePeriodicWork(
            PERIODIC, ExistingPeriodicWorkPolicy.UPDATE,
            PeriodicWorkRequestBuilder<PhotoWorker>(1, TimeUnit.HOURS).setConstraints(constraints(s)).build(),
        )
        watchForNewMedia(c)
    }

    internal fun watchForNewMedia(c: Context) {
        val s = PhotoSettings(c)
        val builder = Constraints.Builder()
            .setRequiredNetworkType(if (s.wifiOnly) NetworkType.UNMETERED else NetworkType.CONNECTED)
            .setRequiresBatteryNotLow(true)
            .addContentUriTrigger(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true)
            .setTriggerContentMaxDelay(2, TimeUnit.MINUTES)
        if (s.videos) builder.addContentUriTrigger(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, true)
        WorkManager.getInstance(c).enqueueUniqueWork(
            ON_NEW, ExistingWorkPolicy.REPLACE,
            OneTimeWorkRequestBuilder<PhotoWorker>()
                .setConstraints(builder.build())
                .build(),
        )
    }

    /** One pass now (the button), on top of the scheduled ones. */
    fun runNow(c: Context) {
        WorkManager.getInstance(c).enqueue(
            OneTimeWorkRequestBuilder<PhotoWorker>().setConstraints(constraints(PhotoSettings(c))).build(),
        )
    }
}

/**
 * Uploads the photos and videos that are new since the last pass into the chosen space, as
 * `<album>/<year>/<month>/<name>` (the album is the phone's folder: Camera, Screenshots…).
 *
 * A file the node already has at that path with the same size counts as done, so reinstalling
 * the app or resetting its progress never uploads a photo twice; a different file with the same
 * name keeps both (`name_<id>.jpg`).
 */
class PhotoWorker(private val context: Context, params: WorkerParameters) : Worker(context, params) {
    /** Files left out in this pass because each could not be read or was refused for itself. */
    private var skipped = 0

    private class Item(val id: Long, val added: Long, val name: String, val size: Long, val taken: Long, val album: String, val uri: Uri)

    override fun doWork(): Result {
        val settings = PhotoSettings(context)
        if (!settings.enabled || !PhotoSync.hasPermission(context)) return Result.success()
        return try {
            val node = Config.connect(context)
            ensureSpace(node, settings.space)
            var sent = 0
            sent += pass(node, settings, "images", MediaStore.Images.Media.EXTERNAL_CONTENT_URI)
            if (settings.videos) sent += pass(node, settings, "video", MediaStore.Video.Media.EXTERNAL_CONTENT_URI)
            settings.lastRun = "${SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.US).format(Date())}: $sent uploaded" +
                if (skipped > 0) ", $skipped skipped" else ""
            Result.success()
        } catch (e: AmanaException.Network) {
            settings.lastRun = "waiting for the node: ${e.message}"; Result.retry()
        } catch (e: Exception) {
            settings.lastRun = "failed: ${e.message}"; Result.retry()
        } finally {
            // The content trigger is single-shot: arm it again.
            if (settings.enabled) PhotoSync.watchForNewMedia(context)
        }
    }

    private fun ensureSpace(node: AmanaClient, name: String) {
        if (node.spaces().none { it.name == name }) node.createSpace(name)
    }

    private fun pass(node: AmanaClient, settings: PhotoSettings, collection: String, base: Uri): Int {
        val (markAdded, markId) = settings.mark(collection)
        val projection = arrayOf(
            MediaStore.MediaColumns._ID, MediaStore.MediaColumns.DATE_ADDED, MediaStore.MediaColumns.DISPLAY_NAME,
            MediaStore.MediaColumns.SIZE, MediaStore.MediaColumns.DATE_TAKEN, MediaStore.MediaColumns.BUCKET_DISPLAY_NAME,
        )
        val items = ArrayList<Item>()
        context.contentResolver.query(
            base, projection,
            "${MediaStore.MediaColumns.DATE_ADDED} > ? OR (${MediaStore.MediaColumns.DATE_ADDED} = ? AND ${MediaStore.MediaColumns._ID} > ?)",
            arrayOf("$markAdded", "$markAdded", "$markId"),
            "${MediaStore.MediaColumns.DATE_ADDED} ASC, ${MediaStore.MediaColumns._ID} ASC",
        )?.use { c ->
            while (c.moveToNext()) {
                val id = c.getLong(0)
                val added = c.getLong(1)
                val taken = c.getLong(4).takeIf { it > 0 } ?: (added * 1000)
                items += Item(id, added, c.getString(2) ?: "$id", c.getLong(3), taken, c.getString(5) ?: "Other", android.content.ContentUris.withAppendedId(base, id))
            }
        }

        val known = HashMap<String, Map<String, Long>>() // folder -> name -> size, listed once per pass
        val month = SimpleDateFormat("yyyy/MM", Locale.US).apply { timeZone = TimeZone.getDefault() }
        var sent = 0
        for (item in items) {
            if (isStopped) break
            val folder = "${clean(item.album)}/${month.format(Date(item.taken))}"
            val there = known.getOrPut(folder) { listing(node, settings.space, folder) }
            var name = clean(item.name)
            val existing = there[name]
            if (existing != null && existing == item.size) {
                settings.setMark(collection, item.added, item.id); continue // already on the node
            }
            if (existing != null) name = name.substringBeforeLast('.') + "_${item.id}" + name.substringAfterLast('.', "").let { if (it.isEmpty()) "" else ".$it" }

            val temp = File.createTempFile("photo", null, context.cacheDir)
            try {
                val input = context.contentResolver.openInputStream(item.uri) ?: continue // gone since the query
                input.use { src -> temp.outputStream().use { src.copyTo(it) } }
                node.upload(settings.space, "$folder/$name", temp.path)
                known[folder] = there + (name to temp.length())
                sent++
            } catch (e: java.io.IOException) {
                skipped++ // this file cannot be read here: leave it, and carry on with the others
            } catch (e: SecurityException) {
                skipped++
            } finally { temp.delete() }
            // What the node says (network, not authorized, quota) leaves the pass and the mark as
            // they are: it is retried later. A file that cannot be read on the phone does not hold
            // back all that follows.
            settings.setMark(collection, item.added, item.id)
        }
        return sent
    }

    private fun listing(node: AmanaClient, space: String, folder: String): Map<String, Long> =
        try { node.list(space, folder).filter { !it.isDir }.associate { it.name to it.size.toLong() } }
        catch (_: AmanaException.NotFound) { emptyMap() }
        catch (_: AmanaException.Other) { emptyMap() } // a folder that does not exist yet

    /**
     * A name that is safe as one path component: no `/`, and no leading dot, which would be `..` or
     * one of the hidden folders the applications keep in a space (`.thumbnails`, `.albums`).
     */
    private fun clean(name: String) = name.replace('/', '_').trimStart('.').ifBlank { "_" }
}
