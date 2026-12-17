package fr.sentiens.amana

import android.content.Context

/**
 * The space the app shows for an account: Files and the gallery are about this one. It is chosen
 * in the account menu, kept on the phone for each account, and null until one is chosen.
 */
object CurrentSpace {
    private fun prefs(ctx: Context) = ctx.applicationContext.getSharedPreferences("current-space", Context.MODE_PRIVATE)

    fun get(ctx: Context, account: String): String? = prefs(ctx).getString(account, null)

    fun set(ctx: Context, account: String, space: String) = prefs(ctx).edit().putString(account, space).apply()

    /** The account left the phone. */
    fun forget(ctx: Context, account: String) = prefs(ctx).edit().remove(account).apply()
}
