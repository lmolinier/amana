package fr.sentiens.amana.backup

import fr.sentiens.amana.*
import fr.sentiens.amana.core.*
import fr.sentiens.amana.ui.*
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
        val legacy = Prefs.of(c, "photosync")
        val owner = Accounts.list(c).let { l -> l.firstOrNull { it.id == "first" } ?: l.firstOrNull() } ?: return
        val wm = WorkManager.getInstance(c)
        wm.cancelUniqueWork(LEGACY_PERIODIC); wm.cancelUniqueWork(LEGACY_ON_NEW); wm.cancelUniqueWork(LEGACY_RESUME)
        if (legacy.all.isEmpty()) return
        val target = Prefs.of(c, "photosync-${owner.id}")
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
        Prefs.of(c, "photosync-$account").edit().clear().apply()
        SyncLog.clear(c, account)
        SyncProgress.update(account, null)
    }

    /** What a pass needs to run: the network the user chose, the battery not low, the charger if asked. */
    private fun conditions(s: PhotoSettings, anyNetwork: Boolean = false) = Constraints.Builder()
        .setRequiredNetworkType(if (s.wifiOnly && !anyNetwork) NetworkType.UNMETERED else NetworkType.CONNECTED)
        .setRequiresBatteryNotLow(true)
        .setRequiresCharging(s.chargingOnly)

    private fun constraints(s: PhotoSettings, anyNetwork: Boolean = false) = conditions(s, anyNetwork).build()

    /** A pass of `account`, started by `trigger`: what every request of this object has in common. */
    private fun pass(account: String, trigger: String) =
        OneTimeWorkRequestBuilder<PhotoWorker>().addTag(tag(account)).setInputData(trigger(trigger, account))

    /** Applies the settings: a periodic pass, and a pass as soon as a new photo shows up. */
    fun apply(c: Context, account: String) {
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
        val constraints = conditions(s)
            .addContentUriTrigger(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true)
            .addContentUriTrigger(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, true)
            .setTriggerContentMaxDelay(2, TimeUnit.MINUTES)
            .build()
        WorkManager.getInstance(c).enqueueUniqueWork(onNew(account), ExistingWorkPolicy.REPLACE, pass(account, NEW_PHOTOS).setConstraints(constraints).build())
    }

    /**
     * One pass now (the button), on top of the scheduled ones. `anyNetwork`: once, over mobile data
     * too, although the backup is set to Wi-Fi only.
     */
    fun runNow(c: Context, anyNetwork: Boolean = false, account: String) {
        WorkManager.getInstance(c).enqueue(pass(account, MANUAL).setConstraints(constraints(PhotoSettings(c, account), anyNetwork)).build())
    }

    /** Stops the backup for `millis` (null: until it is resumed); a pass under way ends after the files in flight. */
    fun pause(c: Context, millis: Long?, account: String) {
        val s = PhotoSettings(c, account)
        val wm = WorkManager.getInstance(c)
        if (millis == null) { s.pausedUntil = Long.MAX_VALUE; wm.cancelUniqueWork(resumeName(account)); return }
        s.pausedUntil = System.currentTimeMillis() + millis
        wm.enqueueUniqueWork(
            resumeName(account), ExistingWorkPolicy.REPLACE,
            pass(account, SCHEDULED).setInitialDelay(millis + 1000, TimeUnit.MILLISECONDS).setConstraints(constraints(s)).build(),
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
            pass(account, SCHEDULED)
                .setInitialDelay(1, TimeUnit.MINUTES)
                .setBackoffCriteria(androidx.work.BackoffPolicy.LINEAR, 1, TimeUnit.MINUTES)
                .setConstraints(constraints(s)).build(),
        )
    }

    /** Ends the pause and starts a pass now. */
    fun resume(c: Context, account: String) {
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

    const val SCHEDULED = "scheduled"
    const val NEW_PHOTOS = "new photos"
    const val MANUAL = "manual"
    internal const val TRIGGER = "trigger"
    internal const val ACCOUNT = "account"
    private fun trigger(what: String, account: String) =
        androidx.work.Data.Builder().putString(TRIGGER, what).putString(ACCOUNT, account).build()

    /**
     * What keeps the system from starting a pass right now, if anything: the network (Wi-Fi when
     * the backup is set to Wi-Fi only) or a low battery. These are the constraints of the work.
     */
    fun blocker(c: Context, account: String): String? { // BLOCK_NETWORK, BLOCK_WIFI, BLOCK_BATTERY: the screen words them
        val cm = c.getSystemService(android.net.ConnectivityManager::class.java)
        val caps = cm?.getNetworkCapabilities(cm.activeNetwork)
        if (caps == null || !caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET)) return BLOCK_NETWORK
        if (PhotoSettings(c, account).wifiOnly && !caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_NOT_METERED)) return BLOCK_WIFI
        val link = NodeLink.status
        if (PhotoSettings(c, account).homeOnly && (link.state == NodeLink.State.OK || link.state == NodeLink.State.SLOW) && link.route != NodeLink.LOCAL) return BLOCK_HOME
        val battery = c.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
        if (PhotoSettings(c, account).chargingOnly && battery != null) {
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
    fun nextScheduled(c: Context, account: String): Long = try {
        WorkManager.getInstance(c).getWorkInfosForUniqueWork(periodic(account)).get()
            .firstOrNull { it.state == androidx.work.WorkInfo.State.ENQUEUED }?.nextScheduleTimeMillis ?: 0L
    } catch (_: Exception) { 0L }
}
