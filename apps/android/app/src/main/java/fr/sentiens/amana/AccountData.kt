package fr.sentiens.amana

import android.content.Context

/**
 * What the phone keeps for an account besides the account itself, which goes when the account does:
 * its photo backup, and what its gallery kept. [Accounts] only holds the list; it knows none of this.
 */
object AccountData {
    fun forget(c: Context, a: Account) {
        PhotoSync.forget(c, a.id)
        Library.forget(c, a.id)
    }
}
