package fr.sentiens.amana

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
    fun explain(raw: String, space: String): String {
        val t = raw.lowercase()
        return when {
            "unreadable ticket" in t -> "The node's address is unreadable. Connect this phone again in Settings."
            "locked" in t -> "Your account is locked on the node. Unlock it in Settings."
            "not authorized" in t || "key authorized" in t || "closed the connection" in t ->
                "The node does not recognise this phone. Connect it again in Settings."
            "only the space owner" in t || "forbidden" in t ->
                "The space “$space” is read-only for you. Choose a space you own, below."
            "quota" in t -> "The node's storage quota is reached. Free some space or raise the quota."
            "no space left" in t || "i/o error" in t && "node" in t -> "The node's disk is full or unavailable."
            "unknown space" in t || "not found" in t && "space" in t ->
                "The space “$space” does not exist on the node."
            "timeout" in t || "timed out" in t ->
                "The node did not answer in time. It may be asleep, or the network too slow."
            "unreachable" in t || "refused" in t || "connect" in t || "network" in t ->
                "The node cannot be reached from here."
            else -> raw
        }
    }

    /** `Today 14:32`, `Yesterday 09:10`, `3 Dec 18:20`. */
    fun when_(ms: Long): String {
        val time = SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(ms))
        val then = Calendar.getInstance().apply { timeInMillis = ms }
        val now = Calendar.getInstance()
        fun sameDay(a: Calendar, b: Calendar) = a.get(Calendar.YEAR) == b.get(Calendar.YEAR) && a.get(Calendar.DAY_OF_YEAR) == b.get(Calendar.DAY_OF_YEAR)
        val yesterday = Calendar.getInstance().apply { add(Calendar.DAY_OF_YEAR, -1) }
        return when {
            sameDay(then, now) -> "Today $time"
            sameDay(then, yesterday) -> "Yesterday $time"
            else -> SimpleDateFormat("d MMM HH:mm", Locale.getDefault()).format(Date(ms))
        }
    }

    fun duration(ms: Long): String {
        val s = (ms / 1000).coerceAtLeast(0)
        return if (s < 60) "$s s" else "${s / 60} min ${s % 60} s"
    }

    /** `3.2 MB/s`. */
    fun rate(bytesPerSecond: Long): String = size(bytesPerSecond) + "/s"

    fun files(n: Int) = if (n == 1) "1 file" else "$n files"
}
