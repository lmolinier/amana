package fr.sentiens.amana.backup

import fr.sentiens.amana.core.*
import fr.sentiens.amana.ui.*
import android.content.Context
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import org.json.JSONArray
import org.json.JSONObject

/** One file a pass dealt with, kept in the history when it was not simply already on the node. */
class SyncFile(val name: String, val status: String, val size: Long, val detail: String) {
    companion object {
        const val UPLOADED = "uploaded"
        const val SKIPPED = "skipped"
        const val FAILED = "failed"
    }
}

/** What one pass of the photo backup did. */
class SyncRun(
    val start: Long,
    val end: Long,
    /** What started it: scheduled, new photos, manual. */
    val trigger: String,
    val uploaded: Int,
    /** Found on the node already (same path, same size): nothing sent. */
    val present: Int,
    val skipped: Int,
    val bytes: Long,
    /** done, stopped, waiting (the node cannot be reached), failed. */
    val outcome: String,
    val message: String,
    val files: List<SyncFile>,
    /** How many files are not listed (the list is capped). */
    val filesCut: Int,
    /** Identical passes that failed one after the other count as one, retried this many times. */
    val attempts: Int = 1,
) {
    companion object {
        const val DONE = "done"
        const val STOPPED = "stopped"
        const val WAITING = "waiting"
        const val FAILED = "failed"
    }
}

/**
 * The history of the passes, in a small file of the app's private storage: the last
 * [MAX_RUNS] passes, each with the files it uploaded or could not (at most [MAX_FILES]).
 * Passes that found nothing to do are not kept: the status line says when the last one ran.
 */
object SyncLog {
    const val MAX_RUNS = 100
    const val MAX_FILES = 100
    internal fun fileName(account: String) = "photosync-history-$account.json"

    /** Newest first. */
    @Synchronized
    fun runs(c: Context, account: String): List<SyncRun> = try {
        val array = JSONArray(File(c.filesDir, fileName(account)).takeIf { it.exists() }?.readText() ?: "[]")
        (0 until array.length()).map { read(array.getJSONObject(it)) }
    } catch (e: Exception) {
        // Unreadable: start again rather than fail, but keep the file, which the next write would replace.
        android.util.Log.w("SyncLog", "the history of $account is unreadable", e)
        File(c.filesDir, fileName(account)).renameTo(File(c.filesDir, fileName(account) + ".corrupt"))
        emptyList()
    }

    @Synchronized
    fun add(c: Context, run: SyncRun, account: String) {
        val before = runs(c, account)
        val last = before.firstOrNull()
        // The system retries a pass that failed again and again: that is one line, not a hundred.
        val merged = if (last != null && run.outcome != SyncRun.DONE && last.outcome == run.outcome &&
            last.message == run.message && last.uploaded == 0 && run.uploaded == 0
        ) {
            SyncRun(last.start, run.end, last.trigger, 0, run.present, run.skipped, run.bytes, run.outcome, run.message,
                run.files, run.filesCut, last.attempts + 1)
        } else run
        save(c, account, (listOf(merged) + (if (merged === run) before else before.drop(1))).take(MAX_RUNS))
    }

    @Synchronized
    fun clear(c: Context, account: String) { File(c.filesDir, fileName(account)).delete() }

    private fun save(c: Context, account: String, runs: List<SyncRun>) {
        val FILE = fileName(account)
        val array = JSONArray()
        runs.forEach { array.put(write(it)) }
        val file = File(c.filesDir, FILE)
        file.writeAtomic(array.toString())
    }

    private fun write(r: SyncRun) = JSONObject()
        .put("start", r.start).put("end", r.end).put("trigger", r.trigger)
        .put("uploaded", r.uploaded).put("present", r.present).put("skipped", r.skipped)
        .put("bytes", r.bytes).put("outcome", r.outcome).put("message", r.message)
        .put("cut", r.filesCut).put("attempts", r.attempts)
        .put("files", JSONArray().apply {
            r.files.forEach {
                put(JSONObject().put("name", it.name).put("status", it.status).put("size", it.size).put("detail", it.detail))
            }
        })

    private fun read(o: JSONObject): SyncRun {
        val files = o.optJSONArray("files") ?: JSONArray()
        return SyncRun(
            start = o.getLong("start"), end = o.getLong("end"), trigger = o.optString("trigger", "scheduled"),
            uploaded = o.optInt("uploaded"), present = o.optInt("present"), skipped = o.optInt("skipped"),
            bytes = o.optLong("bytes"), outcome = o.optString("outcome", SyncRun.DONE), message = o.optString("message"),
            filesCut = o.optInt("cut"), attempts = o.optInt("attempts", 1),
            files = (0 until files.length()).map {
                val f = files.getJSONObject(it)
                SyncFile(f.getString("name"), f.getString("status"), f.optLong("size"), f.optString("detail"))
            },
        )
    }
}

/**
 * The pass that is running now, if any. The worker and the screens live in the same process, so
 * the worker publishes here and a screen that is open listens: nothing is kept on disk.
 */
object SyncProgress {
    class Sent(val path: String, val size: Long, val at: Long)

    class State(
        val trigger: String,
        /** Files to look at in this pass (photos and videos). */
        val total: Int,
        val done: Int,
        val uploaded: Int,
        val bytes: Long,
        /** The file being dealt with. */
        val current: String,
        /** What the pass is at: [CONNECTING], [LISTING] or [UPLOADING]. */
        val stage: String = UPLOADING,
        /** Bytes per second over the last seconds of the pass; 0 until it can be told. */
        val speed: Long = 0,
        /** The files on their way at this moment (several travel at once). */
        val active: List<String> = emptyList(),
        /** The last files sent in this pass, newest first. */
        val lately: List<Sent> = emptyList(),
        /** Size of the files of this pass, and how much of it is done (files in flight included). */
        val totalBytes: Long = 0,
        val doneBytes: Long = 0,
    ) {
        companion object {
            const val CONNECTING = "connecting"
            const val LISTING = "listing"
            const val UPLOADING = "uploading"
        }
    }

    private val states = java.util.concurrent.ConcurrentHashMap<String, State>()
    private val listeners = CopyOnWriteArrayList<() -> Unit>()

    /** The pass of this account, if one is running: each account has its own, and they may overlap. */
    fun of(account: String): State? = states[account]

    fun listen(l: () -> Unit) { listeners.add(l) }
    fun unlisten(l: () -> Unit) { listeners.remove(l) }

    /** `null`: no pass of this account is running (any more). Called from the worker's thread. */
    fun update(account: String, s: State?) {
        if (s == null) states.remove(account) else states[account] = s
        listeners.forEach { it() }
    }
}
