package fr.sentiens.amana

import android.content.Context

/** What the gallery shows of the persons the node's face index found. */
object PeopleSettings {
    /** How many persons at most, the persons with a name apart (they are always there). */
    val choices = listOf(20, 50, 100, 200, 500)
    const val DEFAULT = 50

    private fun prefs(ctx: Context) = ctx.getSharedPreferences("people", Context.MODE_PRIVATE)

    fun limit(ctx: Context): Int = prefs(ctx).getInt("limit", DEFAULT)

    fun setLimit(ctx: Context, n: Int) = prefs(ctx).edit().putInt("limit", n).apply()
}
