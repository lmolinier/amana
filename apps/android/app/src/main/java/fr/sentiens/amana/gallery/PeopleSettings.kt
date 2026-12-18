package fr.sentiens.amana.gallery

import fr.sentiens.amana.core.*
import android.content.Context

/** What the gallery shows of the persons the node's face index found. */
object PeopleSettings {
    /** How many persons at most, the persons with a name apart (they are always there). */
    val choices = listOf(20, 50, 100, 200, 500)
    const val DEFAULT = 50

    private fun prefs(ctx: Context) = Prefs.of(ctx, "people")

    fun limit(ctx: Context): Int = prefs(ctx).getInt("limit", DEFAULT)

    /** How the face is shown in the pictures of a person (they are centred on it in all cases). */
    const val MARK_NONE = 0
    const val MARK_FRAME = 1
    const val MARK_FADE = 2

    fun mark(ctx: Context): Int = prefs(ctx).getInt("mark", MARK_NONE)

    fun setMark(ctx: Context, m: Int) = prefs(ctx).edit().putInt("mark", m).apply()

    fun setLimit(ctx: Context, n: Int) = prefs(ctx).edit().putInt("limit", n).apply()
}
