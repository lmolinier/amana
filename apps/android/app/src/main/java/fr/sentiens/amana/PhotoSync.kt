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

    /** The backup is paused until this time (epoch ms); [Long.MAX_VALUE] until it is resumed by hand; 0 when it is not. */
    var pausedUntil: Long
        get() = prefs.getLong("pausedUntil", 0L)
        set(v) = prefs.edit().putLong("pausedUntil", v).apply()
    val paused: Boolean get() = pausedUntil > System.currentTimeMillis()

    /** Progress per collection: the last (date added, id) uploaded, so a run resumes where it stopped. */
    fun mark(collection: String): Pair<Long, Long> =
        prefs.getLong("$collection.added", 0L) to prefs.getLong("$collection.id", 0L)
    fun setMark(collection: String, added: Long, id: Long) =
        prefs.edit().putLong("$collection.added", added).putLong("$collection.id", id).apply()

    /** How the last pass ended: when, how ([SyncRun] outcome), what it said, how many it uploaded. */
    class Last(val at: Long, val outcome: String, val message: String, val uploaded: Int)

    var last: Last?
        get() = prefs.getLong("lastAt", 0L).takeIf { it > 0 }?.let {
            Last(it, prefs.getString("lastOutcome", SyncRun.DONE) ?: SyncRun.DONE, prefs.getString("lastMessage", "") ?: "", prefs.getInt("lastUploaded", 0))
        }
        set(v) {
            val e = prefs.edit()
            if (v == null) e.remove("lastAt") else e.putLong("lastAt", v.at).putString("lastOutcome", v.outcome)
                .putString("lastMessage", v.message).putInt("lastUploaded", v.uploaded)
            e.apply()
        }

    /** When a pass last went to its end without a problem (epoch ms), 0 if none yet. */
    var lastGood: Long
        get() = prefs.getLong("lastGood", 0L)
        set(v) = prefs.edit().putLong("lastGood", v).apply()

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

    private fun constraints(s: PhotoSettings, anyNetwork: Boolean = false) = Constraints.Builder()
        .setRequiredNetworkType(if (s.wifiOnly && !anyNetwork) NetworkType.UNMETERED else NetworkType.CONNECTED)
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
            PeriodicWorkRequestBuilder<PhotoWorker>(1, TimeUnit.HOURS)
                .setConstraints(constraints(s)).setInputData(trigger(SCHEDULED)).build(),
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
                .setInputData(trigger(NEW_PHOTOS))
                .build(),
        )
    }

    /**
     * One pass now (the button), on top of the scheduled ones. `anyNetwork`: once, over mobile data
     * too, although the backup is set to Wi-Fi only.
     */
    fun runNow(c: Context, anyNetwork: Boolean = false) {
        WorkManager.getInstance(c).enqueue(
            OneTimeWorkRequestBuilder<PhotoWorker>()
                .setConstraints(constraints(PhotoSettings(c), anyNetwork)).setInputData(trigger(MANUAL)).build(),
        )
    }

    private const val RESUME = "amana-photos-resume"

    /** Stops the backup for `millis` (null: until it is resumed); a pass under way ends after the files in flight. */
    fun pause(c: Context, millis: Long?) {
        val s = PhotoSettings(c)
        val wm = WorkManager.getInstance(c)
        if (millis == null) { s.pausedUntil = Long.MAX_VALUE; wm.cancelUniqueWork(RESUME); return }
        s.pausedUntil = System.currentTimeMillis() + millis
        wm.enqueueUniqueWork(
            RESUME, ExistingWorkPolicy.REPLACE,
            OneTimeWorkRequestBuilder<PhotoWorker>()
                .setInitialDelay(millis + 1000, TimeUnit.MILLISECONDS)
                .setConstraints(constraints(s)).setInputData(trigger(SCHEDULED)).build(),
        )
    }

    /** Ends the pause and starts a pass now. */
    fun resume(c: Context) {
        PhotoSettings(c).pausedUntil = 0
        WorkManager.getInstance(c).cancelUniqueWork(RESUME)
        runNow(c)
    }

    /** What started a pass, as the history shows it. */
    const val SCHEDULED = "scheduled"
    const val NEW_PHOTOS = "new photos"
    const val MANUAL = "manual"
    internal const val TRIGGER = "trigger"
    private fun trigger(what: String) = androidx.work.Data.Builder().putString(TRIGGER, what).build()

    /** The photos and videos of the phone, past the progress mark: those a pass has yet to look at. */
    internal fun query(c: Context, settings: PhotoSettings, collection: String, base: Uri): List<PhotoWorker.Item> {
        val (markAdded, markId) = settings.mark(collection)
        val projection = arrayOf(
            MediaStore.MediaColumns._ID, MediaStore.MediaColumns.DATE_ADDED, MediaStore.MediaColumns.DISPLAY_NAME,
            MediaStore.MediaColumns.SIZE, MediaStore.MediaColumns.DATE_TAKEN, MediaStore.MediaColumns.BUCKET_DISPLAY_NAME,
        )
        val items = ArrayList<PhotoWorker.Item>()
        c.contentResolver.query(
            base, projection,
            "${MediaStore.MediaColumns.DATE_ADDED} > ? OR (${MediaStore.MediaColumns.DATE_ADDED} = ? AND ${MediaStore.MediaColumns._ID} > ?)",
            arrayOf("$markAdded", "$markAdded", "$markId"),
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

    /** How many files wait for the next pass; -1 when the phone's photos cannot be read (no permission). */
    fun pending(c: Context): Int = counts(c)?.second ?: -1

    /** (photos and videos on the phone, those that wait for the next pass); null without permission. */
    fun counts(c: Context): Pair<Int, Int>? {
        if (!hasPermission(c)) return null
        val s = PhotoSettings(c)
        return try {
            val collections = listOf("images" to MediaStore.Images.Media.EXTERNAL_CONTENT_URI) +
                if (s.videos) listOf("video" to MediaStore.Video.Media.EXTERNAL_CONTENT_URI) else emptyList()
            var total = 0
            var waiting = 0
            for ((name, base) in collections) {
                c.contentResolver.query(base, arrayOf(MediaStore.MediaColumns._ID), null, null, null)?.use { total += it.count }
                waiting += query(c, s, name, base).size
            }
            total to waiting
        } catch (_: SecurityException) { null }
    }

    /**
     * What keeps the system from starting a pass right now, if anything: the network (Wi-Fi when
     * the backup is set to Wi-Fi only) or a low battery. These are the constraints of the work.
     */
    fun blocker(c: Context): String? {
        val cm = c.getSystemService(android.net.ConnectivityManager::class.java)
        val caps = cm?.getNetworkCapabilities(cm.activeNetwork)
        if (caps == null || !caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET)) return "a network"
        if (PhotoSettings(c).wifiOnly && !caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_NOT_METERED)) return "Wi-Fi"
        val battery = c.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
        if (battery != null) {
            val level = battery.getIntExtra(android.os.BatteryManager.EXTRA_LEVEL, -1)
            val scale = battery.getIntExtra(android.os.BatteryManager.EXTRA_SCALE, -1)
            val status = battery.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1)
            val charging = status == android.os.BatteryManager.BATTERY_STATUS_CHARGING || status == android.os.BatteryManager.BATTERY_STATUS_FULL
            if (level >= 0 && scale > 0 && level * 100 / scale < 15 && !charging) return "the battery to charge"
        }
        return null
    }

    /** When the scheduled pass is next due (epoch ms), or 0 if the system has not said. Blocks: not on the main thread. */
    fun nextScheduled(c: Context): Long = try {
        WorkManager.getInstance(c).getWorkInfosForUniqueWork(PERIODIC).get()
            .firstOrNull { it.state == androidx.work.WorkInfo.State.ENQUEUED }?.nextScheduleTimeMillis ?: 0L
    } catch (_: Exception) { 0L }
}

/** How many files travel to the node at once. */
private const val PARALLEL = 4
private const val CHANNEL = "photo-backup"
private const val NOTIFICATION = 7001

/**
 * Uploads the photos and videos that are new since the last pass into the chosen space, as
 * `<album>/<year>/<month>/<name>` (the album is the phone's folder: Camera, Screenshots…).
 *
 * A file the node already has at that path with the same size counts as done, so reinstalling
 * the app or resetting its progress never uploads a photo twice; a different file with the same
 * name keeps both (`name_<id>.jpg`).
 *
 * What it is doing is published in [SyncProgress] while it runs, and what it did is kept in
 * [SyncLog] when it ends.
 */
class PhotoWorker(private val context: Context, params: WorkerParameters) : Worker(context, params) {
    class Item(val id: Long, val added: Long, val name: String, val size: Long, val taken: Long, val album: String, val uri: Uri)

    private val trigger = inputData.getString(PhotoSync.TRIGGER) ?: PhotoSync.SCHEDULED
    private val started = System.currentTimeMillis()
    private var total = 0
    private var done = 0
    private var uploaded = 0
    private var present = 0
    /** Files left out in this pass because each could not be read or was refused for itself. */
    private var skipped = 0
    private var bytes = 0L
    private var current = ""
    /** The files on their way now, by their place in the pass. */
    private val active = java.util.TreeMap<Int, String>()
    private var node: AmanaClient? = null
    /** The last files sent in this pass, newest first. */
    private val lately = java.util.ArrayDeque<SyncProgress.Sent>()
    private var stage = SyncProgress.State.CONNECTING
    /** (time, bytes sent so far) after each file, over the last seconds: the speed is read from it. */
    private val samples = java.util.ArrayDeque<Pair<Long, Long>>()
    private var lastPublished = 0L
    private val files = ArrayList<SyncFile>()
    private var filesCut = 0

    private fun note(file: SyncFile) {
        if (files.size < SyncLog.MAX_FILES) files += file else filesCut++
    }

    /** Bytes per second over the last 15 seconds of uploading (the start of the pass counts from its first file). */
    private fun speed(): Long {
        val first = samples.peekFirst() ?: return 0
        val last = samples.peekLast() ?: return 0
        val ms = last.first - first.first
        return if (ms < 1000) 0 else (last.second - first.second) * 1000 / ms
    }

    /** Bytes handed to the connection so far, files still travelling included. */
    private fun sent(): Long = node?.bytesSent()?.toLong() ?: bytes

    private fun sampled() {
        val now = System.currentTimeMillis()
        val bytesNow = sent()
        // Nothing has left yet (the files are being read, the node is being asked): the speed counts
        // from the moment the bytes start to flow, not from the first file.
        while (samples.size > 1 && samples.peekFirst()!!.second == bytesNow) samples.pollFirst()
        samples.addLast(now to bytesNow)
        while (samples.size > 2 && now - samples.peekFirst()!!.first > 10_000) samples.pollFirst()
    }

    /** Tells the screens where the pass is; at most a few times a second, unless forced. */
    private fun publish(force: Boolean = false) {
        val now = System.currentTimeMillis()
        if (!force && now - lastPublished < 250) return
        lastPublished = now
        SyncProgress.update(SyncProgress.State(trigger, started, total, done, uploaded, sent(), current, stage, speed(), active.values.toList(), lately.toList()))
        if (stage == SyncProgress.State.UPLOADING) notifyProgress(now)
    }

    private var lastNotified = 0L

    private fun notification(): android.app.Notification {
        val nm = context.getSystemService(android.app.NotificationManager::class.java)
        nm.createNotificationChannel(android.app.NotificationChannel(CHANNEL, "Photo backup", android.app.NotificationManager.IMPORTANCE_LOW))
        val open = android.app.PendingIntent.getActivity(
            context, 0, android.content.Intent(context, MainActivity::class.java),
            android.app.PendingIntent.FLAG_IMMUTABLE or android.app.PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return android.app.Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_sync)
            .setContentTitle("Backing up your photos")
            .setContentText(if (total > 0) "$done of $total" else "Connecting to your node…")
            .setProgress(total.coerceAtLeast(1), done, total == 0)
            .setOngoing(true).setOnlyAlertOnce(true).setContentIntent(open)
            .build()
    }

    /**
     * A pass that runs in the foreground, with a notification, is not stopped by the system after a
     * few minutes or when the screen goes off; without the permission, or when the system refuses
     * to start it from the background, it runs as an ordinary job.
     */
    private fun foreground() {
        runCatching {
            val type = if (Build.VERSION.SDK_INT >= 29) android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC else 0
            setForegroundAsync(androidx.work.ForegroundInfo(NOTIFICATION, notification(), type))
        }
    }

    private fun notifyProgress(now: Long) {
        if (now - lastNotified < 2000) return
        lastNotified = now
        foreground()
    }

    override fun doWork(): Result {
        foreground()
        val settings = PhotoSettings(context)
        if (!settings.enabled || !PhotoSync.hasPermission(context)) return Result.success()
        var outcome = SyncRun.DONE
        var message = ""
        return try {
            if (settings.paused) return Result.success() // the passes of the clock and of new photos wait
            publish(force = true)
            val node = Config.connect(context)
            this.node = node
            ensureSpace(node, settings.space)
            stage = SyncProgress.State.LISTING
            publish(force = true)
            val images = PhotoSync.query(context, settings, "images", MediaStore.Images.Media.EXTERNAL_CONTENT_URI)
            val videos = if (settings.videos) PhotoSync.query(context, settings, "video", MediaStore.Video.Media.EXTERNAL_CONTENT_URI) else emptyList()
            total = images.size + videos.size
            stage = SyncProgress.State.UPLOADING
            publish(force = true)
            upload(node, settings, "images", images)
            upload(node, settings, "video", videos)
            if (isStopped || settings.paused) outcome = SyncRun.STOPPED
            settings.last = PhotoSettings.Last(System.currentTimeMillis(), outcome, "", uploaded)
            if (outcome == SyncRun.DONE) settings.lastGood = System.currentTimeMillis()
            Result.success()
        } catch (e: AmanaException.Network) {
            outcome = SyncRun.WAITING; message = e.message ?: "the node cannot be reached"
            failed(message)
            settings.last = PhotoSettings.Last(System.currentTimeMillis(), outcome, message, uploaded); Result.retry()
        } catch (e: Exception) {
            outcome = SyncRun.FAILED; message = e.message ?: e.javaClass.simpleName
            failed(message)
            settings.last = PhotoSettings.Last(System.currentTimeMillis(), outcome, message, uploaded); Result.retry()
        } finally {
            record(outcome, message)
            SyncProgress.update(null)
            // The content trigger is single-shot: arm it again.
            if (settings.enabled) PhotoSync.watchForNewMedia(context)
        }
    }

    /** The file the pass stopped on, if it stopped on one. */
    private fun failed(message: String) {
        if (current.isNotEmpty()) note(SyncFile(current, SyncFile.FAILED, 0, message))
    }

    /** Keeps the pass in the history, unless it had nothing to do and nothing to report. */
    private fun record(outcome: String, message: String) {
        if (outcome == SyncRun.DONE && uploaded == 0 && present == 0 && skipped == 0) return
        runCatching {
            SyncLog.add(
                context,
                SyncRun(started, System.currentTimeMillis(), trigger, uploaded, present, skipped, bytes, outcome, message, files, filesCut),
            )
        }
    }

    private fun ensureSpace(node: AmanaClient, name: String) {
        if (node.spaces().none { it.name == name }) node.createSpace(name)
    }

    /**
     * Several files travel at once: one at a time, each file waits for its own round trips and for
     * the node to store it, and the link sits idle in between. The progress mark only moves over
     * files that are all done, so a pass cut short never skips one that did not get there.
     */
    private fun upload(node: AmanaClient, settings: PhotoSettings, collection: String, items: List<Item>) {
        val known = HashMap<String, MutableMap<String, Long>>() // folder -> name -> size, listed once per pass
        val month = SimpleDateFormat("yyyy/MM", Locale.US).apply { timeZone = TimeZone.getDefault() }
        val lock = Any()
        val finished = BooleanArray(items.size)
        var mark = 0
        var failure: Throwable? = null
        val pool = java.util.concurrent.Executors.newFixedThreadPool(PARALLEL)
        val slots = java.util.concurrent.Semaphore(PARALLEL)

        fun finish(i: Int) = synchronized(lock) {
            finished[i] = true
            while (mark < items.size && finished[mark]) { settings.setMark(collection, items[mark].added, items[mark].id); mark++ }
        }

        fun send(i: Int, item: Item, path: String, target: String) {
            try {
                val temp = File.createTempFile("photo", null, context.cacheDir)
                try {
                    val input = context.contentResolver.openInputStream(item.uri)
                    if (input == null) { synchronized(lock) { done++; publish() }; finish(i); return } // gone since the query
                    input.use { src -> temp.outputStream().use { src.copyTo(it) } }
                    node.upload(settings.space, target, temp.path)
                    val length = temp.length()
                    synchronized(lock) { uploaded++; bytes += length; note(SyncFile(path, SyncFile.UPLOADED, length, "")); lately.addFirst(SyncProgress.Sent(path, length, System.currentTimeMillis())); if (lately.size > 6) lately.removeLast(); done++; publish() }
                    finish(i)
                } catch (e: java.io.IOException) {
                    // This file cannot be read here: leave it, and carry on with the others.
                    synchronized(lock) { skipped++; note(SyncFile(path, SyncFile.SKIPPED, item.size, "cannot be read on this phone: ${e.message ?: "I/O error"}")); done++; publish() }
                    finish(i)
                } catch (e: SecurityException) {
                    synchronized(lock) { skipped++; note(SyncFile(path, SyncFile.SKIPPED, item.size, "not allowed to read it")); done++; publish() }
                    finish(i)
                } finally { temp.delete() }
            } catch (e: Throwable) {
                // What the node says (network, not authorized, quota) leaves the pass and the mark as
                // they are: it is retried later.
                synchronized(lock) { if (failure == null) { failure = e; current = path } }
            } finally { synchronized(lock) { active.remove(i) }; slots.release() }
        }

        // The speed and the bar move while the files travel, not only when one is complete.
        val ticker = java.util.concurrent.Executors.newSingleThreadScheduledExecutor()
        ticker.scheduleWithFixedDelay({ synchronized(lock) { sampled(); publish(force = true) } }, 1, 1, java.util.concurrent.TimeUnit.SECONDS)

        try {
            for ((i, item) in items.withIndex()) {
                if (isStopped || settings.paused || synchronized(lock) { failure != null }) break
                val folder = "${clean(item.album)}/${month.format(Date(item.taken))}"
                synchronized(lock) { current = "$folder/${clean(item.name)}"; publish() }
                val there = known.getOrPut(folder) { listing(node, settings.space, folder).toMutableMap() }
                var name = clean(item.name)
                val existing = there[name]
                if (existing != null && existing == item.size) {
                    synchronized(lock) { present++; done++ } // already on the node
                    finish(i); continue
                }
                if (existing != null) name = name.substringBeforeLast('.') + "_${item.id}" + name.substringAfterLast('.', "").let { if (it.isEmpty()) "" else ".$it" }
                there[name] = item.size // a later file of the same name must not take this one's place
                val path = "$folder/$name"
                synchronized(lock) {
                    current = path
                    if (samples.isEmpty()) samples.addLast(System.currentTimeMillis() to sent()) // the speed counts from the first upload
                    publish(force = true) // the upload may take a while: say which file it is
                }
                slots.acquire() // wait for a free place
                synchronized(lock) { active[i] = path }
                pool.execute { send(i, item, path, path) }
            }
        } finally {
            pool.shutdown()
            pool.awaitTermination(1, java.util.concurrent.TimeUnit.DAYS)
            ticker.shutdownNow()
        }
        synchronized(lock) { publish(force = true) }
        val failed = synchronized(lock) { failure }
        if (failed != null) throw failed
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
