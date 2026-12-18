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
import androidx.work.WorkInfo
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
import uniffi.amana_ffi.UploadItem

/**
 * What the user chose for one account, and what was done: kept in the app's private preferences.
 * Each account has its own backup: its space, its rules, its progress.
 */
class PhotoSettings(private val context: Context, val account: String = Accounts.activeId(context)) {
    private val prefs = context.getSharedPreferences("photosync-$account", Context.MODE_PRIVATE)

    var enabled: Boolean
        get() = prefs.getBoolean("enabled", false)
        set(v) = prefs.edit().putBoolean("enabled", v).apply()
    var space: String
        get() = prefs.getString("space", null) ?: "photos"
        set(v) = prefs.edit().putString("space", v.trim().ifEmpty { "photos" }).apply()
    var wifiOnly: Boolean
        get() = prefs.getBoolean("wifiOnly", true)
        set(v) = prefs.edit().putBoolean("wifiOnly", v).apply()
    var chargingOnly: Boolean
        get() = prefs.getBoolean("chargingOnly", false)
        set(v) = prefs.edit().putBoolean("chargingOnly", v).apply()
    /** Whether the backup only runs when the node is on this network (at home). */
    var homeOnly: Boolean
        get() = prefs.getBoolean("homeOnly", false)
        set(v) = prefs.edit().putBoolean("homeOnly", v).apply()
    /** A folder of the space the pictures go into, under its root; empty for the root itself. */
    var subfolder: String
        get() = prefs.getString("subfolder", "") ?: ""
        set(v) = prefs.edit().putString("subfolder", v.split('/').map { it.trim().trimStart('.') }.filter { it.isNotEmpty() }.joinToString("/")).apply()
    /** How the date shapes the folders ([LAYOUTS]): by year then month by default. */
    var layout: String
        get() = prefs.getString("layout", null)?.takeIf { it in PhotoSync.LAYOUTS } ?: PhotoSync.LAYOUTS.first()
        set(v) = prefs.edit().putString("layout", v).apply()
    /** Whether each folder of the phone (Camera, Screenshots…) has its own folder on the node. */
    var byFolder: Boolean
        get() = prefs.getBoolean("byFolder", true)
        set(v) = prefs.edit().putBoolean("byFolder", v).apply()

    /**
     * The folders (as the gallery shows them: "Camera", "Screenshots"…) the backup takes pictures
     * from, as (bucket id, name); null when it takes them all.
     */
    var folders: List<Pair<String, String>>?
        get() {
            if (!prefs.getBoolean("foldersChosen", false)) chooseDefaultFolders()
            return prefs.getStringSet("folders", null)?.map { it.substringBefore('|') to it.substringAfter('|') }?.sortedBy { it.second.lowercase() }
        }
        set(v) {
            val e = prefs.edit().putBoolean("foldersChosen", true)
            if (v == null) e.remove("folders") else e.putStringSet("folders", v.map { "${it.first}|${it.second}" }.toSet())
            e.apply()
        }

    /**
     * A new backup takes the camera's folder only (the rest of the phone's pictures are
     * screenshots, downloads, chat apps…); one that already ran keeps taking everything until the
     * user chooses. Settled once the phone's pictures can be read.
     */
    private fun chooseDefaultFolders() {
        if (!PhotoSync.hasPermission(context)) return
        val started = mark("images").first != 0L || mark("video").first != 0L
        if (started) { folders = null; return }
        // No camera folder yet (an empty gallery): nothing is settled, everything is taken until there is one.
        PhotoSync.folders(context).firstOrNull { it.name.equals("Camera", ignoreCase = true) }?.let { folders = listOf(it.id to it.name) }
    }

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
    private const val LEGACY_PERIODIC = "amana-photos-periodic"
    private const val LEGACY_ON_NEW = "amana-photos-on-new"
    private const val LEGACY_RESUME = "amana-photos-resume"
    private fun periodic(a: String) = "amana-photos-periodic-$a"
    private fun onNew(a: String) = "amana-photos-on-new-$a"
    private fun resumeName(a: String) = "amana-photos-resume-$a"
    private fun carryOnName(a: String) = "amana-photos-carry-on-$a"
    private fun tag(a: String) = "amana-photos-$a"

    /** What the backup cannot work without. */
    private fun required(): Array<String> =
        if (Build.VERSION.SDK_INT >= 33) arrayOf(android.Manifest.permission.READ_MEDIA_IMAGES, android.Manifest.permission.READ_MEDIA_VIDEO)
        else arrayOf(android.Manifest.permission.READ_EXTERNAL_STORAGE)

    /** Asked together with the access; without it Android removes the GPS position from the pictures it hands over. */
    fun permissions(): Array<String> =
        if (Build.VERSION.SDK_INT >= 29) required() + android.Manifest.permission.ACCESS_MEDIA_LOCATION else required()

    fun hasPermission(c: Context) = required().all { c.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }

    /** The picture as it was taken, position included, when the app may see it. */
    fun original(c: Context, uri: android.net.Uri): android.net.Uri =
        if (Build.VERSION.SDK_INT >= 29 && c.checkSelfPermission(android.Manifest.permission.ACCESS_MEDIA_LOCATION) == PackageManager.PERMISSION_GRANTED)
            try { android.provider.MediaStore.setRequireOriginal(uri) } catch (_: Exception) { uri }
        else uri

    /**
     * Before the accounts, the phone had one backup, in one set of preferences and one history:
     * it becomes the backup of the first account, and its work is scheduled again under that account.
     */
    fun migrate(c: Context) {
        val legacy = c.getSharedPreferences("photosync", Context.MODE_PRIVATE)
        val owner = Accounts.list(c).let { l -> l.firstOrNull { it.id == "first" } ?: l.firstOrNull() } ?: return
        val wm = WorkManager.getInstance(c)
        wm.cancelUniqueWork(LEGACY_PERIODIC); wm.cancelUniqueWork(LEGACY_ON_NEW); wm.cancelUniqueWork(LEGACY_RESUME)
        if (legacy.all.isEmpty()) return
        val target = c.getSharedPreferences("photosync-${owner.id}", Context.MODE_PRIVATE)
        if (target.all.isEmpty()) {
            val e = target.edit()
            for ((k, v) in legacy.all) when (v) {
                is Boolean -> e.putBoolean(k, v); is Long -> e.putLong(k, v); is Int -> e.putInt(k, v)
                is String -> e.putString(k, v); is Float -> e.putFloat(k, v)
            }
            e.apply()
            File(c.filesDir, "photosync-history.json").takeIf { it.exists() }
                ?.renameTo(File(c.filesDir, SyncLog.fileName(owner.id)))
        }
        legacy.edit().clear().apply()
        apply(c, owner.id)
    }

    /** Schedules the backup of every account that has it on: at the start of the app, and after an update. */
    fun applyAll(c: Context) {
        migrate(c)
        Accounts.list(c).forEach { if (PhotoSettings(c, it.id).enabled) apply(c, it.id) }
    }

    /** An account leaves the phone: its work stops, its settings and history go. */
    fun forget(c: Context, account: String) {
        WorkManager.getInstance(c).cancelAllWorkByTag(tag(account))
        c.getSharedPreferences("photosync-$account", Context.MODE_PRIVATE).edit().clear().apply()
        SyncLog.clear(c, account)
        SyncProgress.update(account, null)
    }

    private fun constraints(s: PhotoSettings, anyNetwork: Boolean = false) = Constraints.Builder()
        .setRequiredNetworkType(if (s.wifiOnly && !anyNetwork) NetworkType.UNMETERED else NetworkType.CONNECTED)
        .setRequiresBatteryNotLow(true)
        .setRequiresCharging(s.chargingOnly)
        .build()

    /** Applies the settings: a periodic pass, and a pass as soon as a new photo shows up. */
    fun apply(c: Context, account: String = Accounts.activeId(c)) {
        val wm = WorkManager.getInstance(c)
        val s = PhotoSettings(c, account)
        if (!s.enabled) {
            wm.cancelUniqueWork(periodic(account)); wm.cancelUniqueWork(onNew(account)); wm.cancelUniqueWork(carryOnName(account)); return
        }
        wm.enqueueUniquePeriodicWork(
            periodic(account), ExistingPeriodicWorkPolicy.UPDATE,
            PeriodicWorkRequestBuilder<PhotoWorker>(1, TimeUnit.HOURS)
                .addTag(tag(account))
                .setConstraints(constraints(s)).setInputData(trigger(SCHEDULED, account)).build(),
        )
        watchForNewMedia(c, account)
    }

    internal fun watchForNewMedia(c: Context, account: String) {
        val s = PhotoSettings(c, account)
        val builder = Constraints.Builder()
            .setRequiredNetworkType(if (s.wifiOnly) NetworkType.UNMETERED else NetworkType.CONNECTED)
            .setRequiresBatteryNotLow(true)
            .setRequiresCharging(s.chargingOnly)
            .addContentUriTrigger(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true)
            .setTriggerContentMaxDelay(2, TimeUnit.MINUTES)
        builder.addContentUriTrigger(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, true)
        WorkManager.getInstance(c).enqueueUniqueWork(
            onNew(account), ExistingWorkPolicy.REPLACE,
            OneTimeWorkRequestBuilder<PhotoWorker>()
                .addTag(tag(account))
                .setConstraints(builder.build())
                .setInputData(trigger(NEW_PHOTOS, account))
                .build(),
        )
    }

    /**
     * One pass now (the button), on top of the scheduled ones. `anyNetwork`: once, over mobile data
     * too, although the backup is set to Wi-Fi only.
     */
    fun runNow(c: Context, anyNetwork: Boolean = false, account: String = Accounts.activeId(c)) {
        WorkManager.getInstance(c).enqueue(
            OneTimeWorkRequestBuilder<PhotoWorker>()
                .addTag(tag(account))
                .setConstraints(constraints(PhotoSettings(c, account), anyNetwork)).setInputData(trigger(MANUAL, account)).build(),
        )
    }

    /** Stops the backup for `millis` (null: until it is resumed); a pass under way ends after the files in flight. */
    fun pause(c: Context, millis: Long?, account: String = Accounts.activeId(c)) {
        val s = PhotoSettings(c, account)
        val wm = WorkManager.getInstance(c)
        if (millis == null) { s.pausedUntil = Long.MAX_VALUE; wm.cancelUniqueWork(resumeName(account)); return }
        s.pausedUntil = System.currentTimeMillis() + millis
        wm.enqueueUniqueWork(
            resumeName(account), ExistingWorkPolicy.REPLACE,
            OneTimeWorkRequestBuilder<PhotoWorker>()
                .addTag(tag(account))
                .setInitialDelay(millis + 1000, TimeUnit.MILLISECONDS)
                .setConstraints(constraints(s)).setInputData(trigger(SCHEDULED, account)).build(),
        )
    }

    /**
     * A pass the system cut short (the time an ordinary job may run, the limit of a foreground
     * service, the network or the Wi-Fi gone) goes on in a minute, as soon as the conditions are
     * back. Without it the rest of a large backup would wait for the next scheduled pass, which
     * is cut short in turn; and the work of new photos, which is armed again at the end of every
     * pass, would replace the pass the system would have put back in the queue.
     */
    internal fun carryOn(c: Context, account: String) {
        val s = PhotoSettings(c, account)
        WorkManager.getInstance(c).enqueueUniqueWork(
            carryOnName(account), ExistingWorkPolicy.REPLACE,
            OneTimeWorkRequestBuilder<PhotoWorker>()
                .addTag(tag(account))
                .setInitialDelay(1, TimeUnit.MINUTES)
                .setBackoffCriteria(androidx.work.BackoffPolicy.LINEAR, 1, TimeUnit.MINUTES)
                .setConstraints(constraints(s)).setInputData(trigger(SCHEDULED, account)).build(),
        )
    }

    /** Ends the pause and starts a pass now. */
    fun resume(c: Context, account: String = Accounts.activeId(c)) {
        PhotoSettings(c, account).pausedUntil = 0
        WorkManager.getInstance(c).cancelUniqueWork(resumeName(account))
        runNow(c, false, account)
    }

    /** What started a pass, as the history shows it. */
    const val BLOCK_NETWORK = "network"
    const val BLOCK_WIFI = "wifi"
    const val BLOCK_BATTERY = "battery"
    const val BLOCK_CHARGING = "charging"
    const val BLOCK_HOME = "home"

    /** How the date shapes the folders, by name: the date pattern each gives ("" for none). */
    val LAYOUTS = listOf("year_month", "year_dash_month", "year", "none")
    fun datePattern(layout: String): String = when (layout) {
        "year_month" -> "yyyy/MM"; "year_dash_month" -> "yyyy-MM"; "year" -> "yyyy"; else -> ""
    }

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
    const val SCHEDULED = "scheduled"
    const val NEW_PHOTOS = "new photos"
    const val MANUAL = "manual"
    internal const val TRIGGER = "trigger"
    internal const val ACCOUNT = "account"
    private fun trigger(what: String, account: String) =
        androidx.work.Data.Builder().putString(TRIGGER, what).putString(ACCOUNT, account).build()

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
        if (!hasPermission(c)) return emptyList()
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
    fun pending(c: Context): Int = counts(c)?.second ?: -1

    /** (photos and videos on the phone, those that wait for the next pass); null without permission. */
    fun counts(c: Context): Pair<Int, Int>? {
        if (!hasPermission(c)) return null
        val s = PhotoSettings(c)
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

    /**
     * What keeps the system from starting a pass right now, if anything: the network (Wi-Fi when
     * the backup is set to Wi-Fi only) or a low battery. These are the constraints of the work.
     */
    fun blocker(c: Context): String? { // BLOCK_NETWORK, BLOCK_WIFI, BLOCK_BATTERY: the screen words them
        val cm = c.getSystemService(android.net.ConnectivityManager::class.java)
        val caps = cm?.getNetworkCapabilities(cm.activeNetwork)
        if (caps == null || !caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET)) return BLOCK_NETWORK
        if (PhotoSettings(c).wifiOnly && !caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_NOT_METERED)) return BLOCK_WIFI
        val link = NodeLink.status
        if (PhotoSettings(c).homeOnly && (link.state == NodeLink.State.OK || link.state == NodeLink.State.SLOW) && link.route != NodeLink.LOCAL) return BLOCK_HOME
        val battery = c.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
        if (PhotoSettings(c).chargingOnly && battery != null) {
            val status = battery.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1)
            if (status != android.os.BatteryManager.BATTERY_STATUS_CHARGING && status != android.os.BatteryManager.BATTERY_STATUS_FULL) return BLOCK_CHARGING
        }
        if (battery != null) {
            val level = battery.getIntExtra(android.os.BatteryManager.EXTRA_LEVEL, -1)
            val scale = battery.getIntExtra(android.os.BatteryManager.EXTRA_SCALE, -1)
            val status = battery.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1)
            val charging = status == android.os.BatteryManager.BATTERY_STATUS_CHARGING || status == android.os.BatteryManager.BATTERY_STATUS_FULL
            if (level >= 0 && scale > 0 && level * 100 / scale < 15 && !charging) return BLOCK_BATTERY
        }
        return null
    }

    /** When the scheduled pass is next due (epoch ms), or 0 if the system has not said. Blocks: not on the main thread. */
    fun nextScheduled(c: Context, account: String = Accounts.activeId(c)): Long = try {
        WorkManager.getInstance(c).getWorkInfosForUniqueWork(periodic(account)).get()
            .firstOrNull { it.state == androidx.work.WorkInfo.State.ENQUEUED }?.nextScheduleTimeMillis ?: 0L
    } catch (_: Exception) { 0L }
}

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
            val images = PhotoSync.query(context, settings, "images", MediaStore.Images.Media.EXTERNAL_CONTENT_URI)
            val videos = PhotoSync.query(context, settings, "video", MediaStore.Video.Media.EXTERNAL_CONTENT_URI)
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
            WorkInfo.STOP_REASON_TIMEOUT -> "time limit of a background job"
            WorkInfo.STOP_REASON_CONSTRAINT_CONNECTIVITY -> "network lost"
            WorkInfo.STOP_REASON_CONSTRAINT_BATTERY_NOT_LOW -> "battery low"
            WorkInfo.STOP_REASON_CONSTRAINT_CHARGING -> "charger unplugged"
            WorkInfo.STOP_REASON_DEVICE_STATE -> "the phone went to sleep (battery saving)"
            WorkInfo.STOP_REASON_BACKGROUND_RESTRICTION -> "background use restricted for the app"
            WorkInfo.STOP_REASON_QUOTA -> "background time used up"
            WorkInfo.STOP_REASON_FOREGROUND_SERVICE_TIMEOUT -> "time limit of a service in the foreground"
            WorkInfo.STOP_REASON_CANCELLED_BY_APP -> "cancelled"
            else -> "stopped by the system ($stopReason)"
        } else "stopped by the system"
        return reason + if (noForeground) "; it could not run in the foreground" else ""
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
