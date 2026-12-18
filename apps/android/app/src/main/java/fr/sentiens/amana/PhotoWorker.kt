package fr.sentiens.amana

import fr.sentiens.amana.backup.*
import fr.sentiens.amana.core.*
import fr.sentiens.amana.gallery.*
import fr.sentiens.amana.ui.*
import android.content.Context
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import androidx.work.WorkInfo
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
import uniffi.amana_ffi.UploadItem

/** How many files travel to the node at once. */
private const val PARALLEL = 4

/** From this size, a file is uploaded alone. */
private const val BIG_FILE = 100L * 1024 * 1024

/**
 * Smaller files travel together, up to this many and this many bytes: a batch is **one** version of
 * the space, where a file alone is one each (a phone with tens of thousands of photos would make
 * tens of thousands of versions, each to be read, replicated and kept). A batch that fails is
 * sent again, so it is kept short enough to cost little to repeat.
 */
private const val BATCH_FILES = 50
private const val BATCH_BYTES = 64L * 1024 * 1024
/** The accounts with a pass under way in this process. */
private val RUNNING: MutableSet<String> = java.util.concurrent.ConcurrentHashMap.newKeySet()
private const val CHANNEL = "photo-backup"
private const val NOTIFICATION = 7001

// Stays in the app's root package: WorkManager keeps the name of this class with the work it has queued,
// and a class that moved would leave the work of the phones that update without a worker.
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
    /** The account this pass backs up: each account has its own backup. */
    private val account = inputData.getString(PhotoSync.ACCOUNT) ?: ""
    private val started = System.currentTimeMillis()
    private var total = 0
    private var done = 0
    private var uploaded = 0
    private var present = 0
    /** Files left out in this pass because each could not be read or was refused for itself. */
    private var skipped = 0
    private var bytes = 0L
    /** Size of everything this pass looks at, and of what is settled (uploaded, already there, left out). */
    private var totalBytes = 0L
    private var settledBytes = 0L

    /** A file is dealt with: the pass is one file and its size further. */
    private fun settle(size: Long) { done++; settledBytes += size }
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
        SyncProgress.update(account, SyncProgress.State(trigger, total, done, uploaded, sent(), current, stage, speed(), active.values.toList(), lately.toList(), totalBytes, (settledBytes + (sent() - bytes).coerceAtLeast(0)).coerceAtMost(totalBytes)))
        if (stage == SyncProgress.State.UPLOADING) notifyProgress(now)
    }

    private var lastNotified = 0L

    private fun notification(): android.app.Notification {
        val nm = context.getSystemService(android.app.NotificationManager::class.java)
        nm.createNotificationChannel(android.app.NotificationChannel(CHANNEL, context.s(R.string.notif_channel), android.app.NotificationManager.IMPORTANCE_LOW))
        val open = android.app.PendingIntent.getActivity(
            context, 0, context.packageManager.getLaunchIntentForPackage(context.packageName) ?: android.content.Intent(),
            android.app.PendingIntent.FLAG_IMMUTABLE or android.app.PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return android.app.Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_sync)
            .setContentTitle(context.s(R.string.notif_title))
            .setSubText(Accounts.list(context).firstOrNull { it.id == account }?.name)
            .setContentText(if (total > 0) context.s(R.string.notif_progress, done, total) else context.s(R.string.notif_connecting))
            .setProgress(1000, if (totalBytes > 0) (1000L * (settledBytes + (sent() - bytes).coerceAtLeast(0)).coerceAtMost(totalBytes) / totalBytes).toInt() else 0, total == 0)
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
            val done = setForegroundAsync(androidx.work.ForegroundInfo(NOTIFICATION + (account.hashCode() and 0xff), notification(), type))
            // The system may refuse, later: a pass started in the background (the clock, a new photo)
            // cannot always become a foreground service. It then runs as an ordinary job, which the
            // system stops after a few minutes: the history says so.
            done.addListener({ if (runCatching { done.get() }.isFailure) noForeground = true }, Runnable::run)
        }
    }

    @Volatile private var noForeground = false
    private var cpu: android.os.PowerManager.WakeLock? = null
    private var wifi: android.net.wifi.WifiManager.WifiLock? = null

    /**
     * With the screen off the processor sleeps and the Wi-Fi slows down to save power, whatever the
     * service in the foreground: a long upload then crawls or stops. Both stay awake during a pass
     * (released at its end; the time limit is only a safety net).
     */
    @Suppress("DEPRECATION")
    private fun stayAwake() {
        runCatching {
            cpu = context.getSystemService(android.os.PowerManager::class.java)
                ?.newWakeLock(android.os.PowerManager.PARTIAL_WAKE_LOCK, "amana:backup")?.apply { setReferenceCounted(false); acquire(6 * 3600_000L) }
        }
        runCatching {
            val mode = if (Build.VERSION.SDK_INT >= 29) android.net.wifi.WifiManager.WIFI_MODE_FULL_LOW_LATENCY else android.net.wifi.WifiManager.WIFI_MODE_FULL_HIGH_PERF
            wifi = context.applicationContext.getSystemService(android.net.wifi.WifiManager::class.java)
                ?.createWifiLock(mode, "amana:backup")?.apply { setReferenceCounted(false); acquire() }
        }
    }

    private fun sleepAgain() {
        runCatching { cpu?.takeIf { it.isHeld }?.release() }
        runCatching { wifi?.takeIf { it.isHeld }?.release() }
        cpu = null; wifi = null
    }

    private fun notifyProgress(now: Long) {
        if (now - lastNotified < 2000) return
        lastNotified = now
        foreground()
    }

    override fun doWork(): Result {
        // Work scheduled before the accounts has none: it is moved to the first account, and ends.
        if (account.isEmpty()) { PhotoSync.migrate(context); return Result.success() }
        // The account left the phone: nothing to back up for it.
        val acct = Accounts.list(context).firstOrNull { it.id == account } ?: return Result.success()
        val settings = PhotoSettings(context, account)
        if (!settings.enabled || !PhotoSync.hasPermission(context)) return Result.success()
        // One pass per account at a time. The clock, a new photo, the button and the end of a pause
        // each start their own, and two passes together would upload the same files twice and each
        // publish its own progress (the screen would flip between the two).
        if (!RUNNING.add(account)) return Result.success()
        var outcome = SyncRun.DONE
        var message = ""
        return try {
            if (settings.paused) return Result.success() // the passes of the clock and of new photos wait
            // Only now that there is a pass to run: the notification of a pass that ends at once
            // (backup off, paused, another pass running) would only flash.
            foreground()
            stayAwake()
            publish(force = true)
            val node = Config.connect(context, acct)
            this.node = node
            if (settings.homeOnly && !atHome(node, acct)) {
                // Not on the node's network: nothing is sent; the next pass looks again.
                outcome = SyncRun.WAITING; message = context.s(R.string.backup_wait_home)
                settings.last = PhotoSettings.Last(System.currentTimeMillis(), outcome, message, 0)
                return Result.success()
            }
            ensureSpace(node, settings.space)
            stage = SyncProgress.State.LISTING
            publish(force = true)
            val images = PhotoMedia.query(context, settings, "images", MediaStore.Images.Media.EXTERNAL_CONTENT_URI)
            val videos = PhotoMedia.query(context, settings, "video", MediaStore.Video.Media.EXTERNAL_CONTENT_URI)
            total = images.size + videos.size
            totalBytes = (images + videos).sumOf { it.size }
            stage = SyncProgress.State.UPLOADING
            publish(force = true)
            upload(node, settings, "images", images)
            upload(node, settings, "video", videos)
            if (isStopped || settings.paused) outcome = SyncRun.STOPPED
            settings.last = PhotoSettings.Last(System.currentTimeMillis(), outcome, "", uploaded)
            if (outcome == SyncRun.DONE) settings.lastGood = System.currentTimeMillis()
            Result.success()
        } catch (e: AmanaException.Network) {
            outcome = SyncRun.WAITING; message = e.message ?: context.s(R.string.sync_unreachable)
            failed(message)
            settings.last = PhotoSettings.Last(System.currentTimeMillis(), outcome, message, uploaded); Result.retry()
        } catch (e: Exception) {
            outcome = SyncRun.FAILED; message = e.message ?: e.javaClass.simpleName
            failed(message)
            settings.last = PhotoSettings.Last(System.currentTimeMillis(), outcome, message, uploaded); Result.retry()
        } finally {
            // Read before the work of new photos is armed again: that replaces this very work when it
            // is the one running, which stops it.
            val cut = isStopped
            sleepAgain()
            if (cut && outcome == SyncRun.DONE) outcome = SyncRun.STOPPED
            if (cut && !settings.paused && message.isEmpty()) message = whyStopped()
            RUNNING.remove(account)
            record(outcome, message)
            SyncProgress.update(account, null)
            // The content trigger is single-shot: arm it again.
            if (settings.enabled) PhotoSync.watchForNewMedia(context, account)
            // Cut short by the system, not by the user: the rest is done soon.
            if (settings.enabled && !settings.paused && cut) PhotoSync.carryOn(context, account)
        }
    }

    /** What the system said when it stopped the pass, to read in the history. */
    private fun whyStopped(): String {
        val reason = if (Build.VERSION.SDK_INT >= 31) when (stopReason) {
            WorkInfo.STOP_REASON_TIMEOUT -> context.s(R.string.stop_timeout)
            WorkInfo.STOP_REASON_CONSTRAINT_CONNECTIVITY -> context.s(R.string.stop_network)
            WorkInfo.STOP_REASON_CONSTRAINT_BATTERY_NOT_LOW -> context.s(R.string.stop_battery)
            WorkInfo.STOP_REASON_CONSTRAINT_CHARGING -> context.s(R.string.stop_charger)
            WorkInfo.STOP_REASON_DEVICE_STATE -> context.s(R.string.stop_sleep)
            WorkInfo.STOP_REASON_BACKGROUND_RESTRICTION -> context.s(R.string.stop_restricted)
            WorkInfo.STOP_REASON_QUOTA -> context.s(R.string.stop_quota)
            WorkInfo.STOP_REASON_FOREGROUND_SERVICE_TIMEOUT -> context.s(R.string.stop_service_timeout)
            WorkInfo.STOP_REASON_CANCELLED_BY_APP -> context.s(R.string.stop_cancelled)
            else -> context.s(R.string.stop_other, stopReason)
        } else context.s(R.string.stop_system)
        return reason + if (noForeground) context.s(R.string.stop_no_foreground) else ""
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
                account,
            )
        }
    }

    /** Whether the node is reached on its own network: the connection may begin through the relay, so give it a few seconds. */
    private fun atHome(node: AmanaClient, acct: Account): Boolean {
        node.spaces() // opens the connection
        repeat(8) {
            if (node.paths().any { it.selected && NodeLink.routeOf(context, acct.ticket, it.kind, it.addr) == NodeLink.LOCAL }) return true
            if (isStopped) return false
            Thread.sleep(1000)
        }
        return false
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
        val dated = PhotoSync.datePattern(settings.layout).takeIf { it.isNotEmpty() }?.let { SimpleDateFormat(it, Locale.US).apply { timeZone = TimeZone.getDefault() } }
        val under = settings.subfolder.split('/').filter { it.isNotEmpty() }.map { clean(it) }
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

        fun send(i: Int, item: Item, path: String, target: String, places: Int) {
            try {
                var temp: File? = null
                var opened: android.os.ParcelFileDescriptor? = null
                try {
                    // The file is read where it is, through its descriptor: no copy of a long video in
                    // the cache first (it would write the whole file to the flash twice). A source
                    // that cannot be reopened by path (not a plain file) is copied, as before.
                    opened = try { context.contentResolver.openFileDescriptor(PhotoSync.original(context, item.uri), "r") } catch (_: java.io.FileNotFoundException) { null }
                    if (opened == null) { synchronized(lock) { settle(item.size); publish() }; finish(i); return } // gone since the query
                    var source = "/proc/self/fd/${opened.fd}"
                    if (!File(source).canRead() || opened.statSize < 0) {
                        val copy = File.createTempFile("photo", null, context.cacheDir).also { temp = it }
                        java.io.FileInputStream(opened.fileDescriptor).use { src -> copy.outputStream().use { src.copyTo(it) } }
                        source = copy.path
                    }
                    val stored = node.upload(settings.space, target, source)
                    LocalCopies.record(context, account, stored.contentHash, item.uri, stored.size.toLong())
                    val length = if (temp != null) temp!!.length() else opened.statSize.takeIf { it >= 0 } ?: item.size
                    synchronized(lock) { uploaded++; bytes += length; note(SyncFile(path, SyncFile.UPLOADED, length, "")); lately.addFirst(SyncProgress.Sent(path, length, System.currentTimeMillis())); if (lately.size > 6) lately.removeLast(); settle(item.size); publish() }
                    finish(i)
                } catch (e: java.io.IOException) {
                    // This file cannot be read here: leave it, and carry on with the others.
                    synchronized(lock) { skipped++; note(SyncFile(path, SyncFile.SKIPPED, item.size, context.s(R.string.sync_file_unreadable, e.message ?: context.s(R.string.sync_io_error)))); settle(item.size); publish() }
                    finish(i)
                } catch (e: SecurityException) {
                    synchronized(lock) { skipped++; note(SyncFile(path, SyncFile.SKIPPED, item.size, context.s(R.string.sync_file_denied))); settle(item.size); publish() }
                    finish(i)
                } finally { temp?.delete(); runCatching { opened?.close() } }
            } catch (e: Throwable) {
                // What the node says (network, not authorized, quota) leaves the pass and the mark as
                // they are: it is retried later.
                synchronized(lock) { if (failure == null) { failure = e; current = path } }
            } finally { synchronized(lock) { active.remove(i) }; slots.release(places) }
        }

        /** One file of a batch: its place in the pass, and where it goes in the space. */
        class Pending(val i: Int, val item: Item, val path: String)

        /**
         * Small files, in one version. Each is opened first (gone or unreadable: left out, as when
         * alone); if the batch then fails (a file changed, the node refused one), its files are
         * sent one by one, which finds the one at fault and sends the others all the same.
         */
        fun sendBatch(batch: List<Pending>) {
            val key = batch.first().i
            val ready = ArrayList<Pending>()
            val opened = ArrayList<android.os.ParcelFileDescriptor>()
            val temps = ArrayList<File>()
            val sources = ArrayList<String>()
            try {
                for (p in batch) {
                    var fd: android.os.ParcelFileDescriptor? = null
                    try {
                        fd = try { context.contentResolver.openFileDescriptor(PhotoSync.original(context, p.item.uri), "r") } catch (_: java.io.FileNotFoundException) { null }
                        if (fd == null) { synchronized(lock) { settle(p.item.size); publish() }; finish(p.i); continue } // gone since the query
                        var source = "/proc/self/fd/${fd.fd}"
                        if (!File(source).canRead() || fd.statSize < 0) {
                            val copy = File.createTempFile("photo", null, context.cacheDir).also { temps += it }
                            java.io.FileInputStream(fd.fileDescriptor).use { src -> copy.outputStream().use { src.copyTo(it) } }
                            source = copy.path
                        }
                        opened += fd; fd = null
                        ready += p; sources += source
                    } catch (e: java.io.IOException) {
                        runCatching { fd?.close() }
                        synchronized(lock) { skipped++; note(SyncFile(p.path, SyncFile.SKIPPED, p.item.size, context.s(R.string.sync_file_unreadable, e.message ?: context.s(R.string.sync_io_error)))); settle(p.item.size); publish() }
                        finish(p.i)
                    } catch (e: SecurityException) {
                        runCatching { fd?.close() }
                        synchronized(lock) { skipped++; note(SyncFile(p.path, SyncFile.SKIPPED, p.item.size, context.s(R.string.sync_file_denied))); settle(p.item.size); publish() }
                        finish(p.i)
                    }
                }
                if (ready.isEmpty()) return
                val stored = try {
                    node.uploadMany(settings.space, ready.mapIndexed { n, p -> UploadItem(p.path, sources[n]) })
                } catch (e: AmanaException.NotAuthorized) { throw e
                } catch (_: AmanaException) { null }
                if (stored == null) {
                    // Close what this batch holds before the files go one by one.
                    opened.forEach { runCatching { it.close() } }; opened.clear()
                    temps.forEach { it.delete() }; temps.clear()
                    for (p in ready) {
                        if (isStopped || synchronized(lock) { failure != null }) return
                        send(p.i, p.item, p.path, p.path, 0)
                    }
                    return
                }
                LocalCopies.recordAll(context, account, ready.mapIndexed { n, p -> Triple(stored[n].contentHash, p.item.uri, stored[n].size.toLong()) })
                synchronized(lock) {
                    for (p in ready) {
                        val length = p.item.size
                        uploaded++; bytes += length; note(SyncFile(p.path, SyncFile.UPLOADED, length, ""))
                        lately.addFirst(SyncProgress.Sent(p.path, length, System.currentTimeMillis())); if (lately.size > 6) lately.removeLast()
                        settle(length)
                    }
                    publish()
                }
                ready.forEach { finish(it.i) }
            } catch (e: Throwable) {
                synchronized(lock) { if (failure == null) { failure = e; current = batch.first().path } }
            } finally {
                opened.forEach { runCatching { it.close() } }
                temps.forEach { it.delete() }
                synchronized(lock) { active.remove(key) }
                slots.release(1)
            }
        }

        val waiting = ArrayList<Pending>()
        var waitingBytes = 0L
        fun flush() {
            if (waiting.isEmpty()) return
            val batch = ArrayList(waiting); waiting.clear(); waitingBytes = 0
            slots.acquire(1) // wait for a free place
            synchronized(lock) { active[batch.first().i] = if (batch.size == 1) batch.first().path else "${batch.first().path} (+${batch.size - 1})"; publish(force = true) }
            pool.execute { sendBatch(batch) }
        }

        // The speed and the bar move while the files travel, not only when one is complete.
        val ticker = java.util.concurrent.Executors.newSingleThreadScheduledExecutor()
        ticker.scheduleWithFixedDelay({ synchronized(lock) { sampled(); publish(force = true) } }, 1, 1, java.util.concurrent.TimeUnit.SECONDS)

        try {
            for ((i, item) in items.withIndex()) {
                if (isStopped || settings.paused || synchronized(lock) { failure != null }) break
                val folder = (under + listOfNotNull(clean(item.album).takeIf { settings.byFolder }, dated?.format(Date(item.taken)))).joinToString("/")
                val at = { name: String -> if (folder.isEmpty()) name else "$folder/$name" }
                synchronized(lock) { current = at(clean(item.name)); publish() }
                val there = known.getOrPut(folder) { listing(node, settings.space, folder).toMutableMap() }
                var name = clean(item.name)
                val existing = there[name]
                if (existing != null && existing == item.size) {
                    synchronized(lock) { present++; settle(item.size) } // already on the node
                    finish(i); continue
                }
                if (existing != null) name = name.substringBeforeLast('.') + "_${item.id}" + name.substringAfterLast('.', "").let { if (it.isEmpty()) "" else ".$it" }
                there[name] = item.size // a later file of the same name must not take this one's place
                val path = at(name)
                synchronized(lock) {
                    current = path
                    if (samples.isEmpty()) samples.addLast(System.currentTimeMillis() to sent()) // the speed counts from the first upload
                    publish(force = true) // the upload may take a while: say which file it is
                }
                if (item.size >= BIG_FILE) {
                    // A long video takes every place: it goes alone (the phone's storage, processor and
                    // link are all it needs), and makes a version of its own.
                    slots.acquire(PARALLEL) // wait for free places
                    synchronized(lock) { active[i] = path }
                    pool.execute { send(i, item, path, path, PARALLEL) }
                } else {
                    // Small files wait for each other: they go together, a version for all.
                    waiting += Pending(i, item, path); waitingBytes += item.size
                    if (waiting.size >= BATCH_FILES || waitingBytes >= BATCH_BYTES) flush()
                }
            }
            if (!isStopped && !settings.paused && synchronized(lock) { failure == null }) flush()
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
