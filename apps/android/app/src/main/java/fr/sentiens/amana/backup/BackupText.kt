package fr.sentiens.amana.backup

import fr.sentiens.amana.core.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.content.Context
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale

/** The words of the backup page: what the node or the system said, put so that anyone can act on it. */
object BackupText {
    /**
     * A reason a pass failed, in a sentence that says what is wrong and what to do. The raw text
     * stays in the details of the pass, for whoever has to dig.
     */
    /**
     * The same for an error in hand: the words of the node are read as for a saved one, and an error
     * that says nothing but its kind (the network, as opposed to a refusal) is put by that kind.
     */
    fun explain(c: Context, e: Throwable, space: String): String {
        val raw = Node.message(e)
        val said = explain(c, raw, space)
        return if (said == raw && e is uniffi.amana_ffi.AmanaException.Network) c.s(R.string.backup_err_unreachable) else said
    }

    fun explain(c: Context, raw: String, space: String): String {
        val t = raw.lowercase()
        return when {
            "unreadable ticket" in t -> c.s(R.string.backup_err_ticket)
            "locked" in t -> c.s(R.string.backup_err_locked)
            "not authorized" in t || "key authorized" in t || "closed the connection" in t ->
                c.s(R.string.backup_err_unknown_device)
            "only the space owner" in t || "forbidden" in t ->
                c.s(R.string.backup_err_readonly, space)
            "quota" in t -> c.s(R.string.backup_err_quota)
            "no space left" in t || "i/o error" in t && "node" in t -> c.s(R.string.backup_err_disk)
            "unknown space" in t || "not found" in t && "space" in t ->
                c.s(R.string.backup_err_no_space, space)
            "timeout" in t || "timed out" in t ->
                c.s(R.string.backup_err_timeout)
            "unreachable" in t || "refused" in t || "connect" in t || "network" in t ->
                c.s(R.string.backup_err_unreachable)
            else -> raw
        }
    }

    /** `Today 14:32`, `Yesterday 09:10`, `3 Dec 18:20`. */
    fun when_(c: Context, ms: Long): String {
        val time = SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(ms))
        val then = Calendar.getInstance().apply { timeInMillis = ms }
        val now = Calendar.getInstance()
        fun sameDay(a: Calendar, b: Calendar) = a.get(Calendar.YEAR) == b.get(Calendar.YEAR) && a.get(Calendar.DAY_OF_YEAR) == b.get(Calendar.DAY_OF_YEAR)
        val yesterday = Calendar.getInstance().apply { add(Calendar.DAY_OF_YEAR, -1) }
        return when {
            sameDay(then, now) -> c.s(R.string.backup_today, time)
            sameDay(then, yesterday) -> c.s(R.string.backup_yesterday, time)
            else -> SimpleDateFormat("d MMM HH:mm", Locale.getDefault()).format(Date(ms))
        }
    }

    fun duration(c: Context, ms: Long): String {
        val s = (ms / 1000).coerceAtLeast(0)
        return if (s < 60) c.s(R.string.backup_seconds, s.toInt()) else c.s(R.string.backup_minutes, (s / 60).toInt(), (s % 60).toInt())
    }

    /** `3.2 MB/s`. */
    fun rate(bytesPerSecond: Long): String = size(bytesPerSecond) + "/s"

    fun files(c: Context, n: Int): String = c.resources.getQuantityString(R.plurals.backup_files, n, n)
}
