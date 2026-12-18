package fr.sentiens.amana.backup

import fr.sentiens.amana.core.*
import android.content.Context

/**
 * What the user chose for one account, and what was done: kept in the app's private preferences.
 * Each account has its own backup: its space, its rules, its progress.
 */
class PhotoSettings(private val context: Context, val account: String) {
    private val prefs = Prefs.of(context, "photosync-$account")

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
        PhotoMedia.folders(context).firstOrNull { it.name.equals("Camera", ignoreCase = true) }?.let { folders = listOf(it.id to it.name) }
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
