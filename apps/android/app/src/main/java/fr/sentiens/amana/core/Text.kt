package fr.sentiens.amana.core

import fr.sentiens.amana.ui.*
import android.content.Context
import androidx.annotation.StringRes

/**
 * A text for the person, kept as a resource and its arguments until it is shown: code that has no
 * screen (a view model, the node's calls) says what to tell, and the screen says it in the
 * language of the phone. An argument may itself be a [UiText].
 */
class UiText private constructor(@StringRes private val res: Int, private val args: List<Any>, private val raw: String?) {
    fun get(c: Context): String =
        raw ?: c.getString(res, *args.map { if (it is UiText) it.get(c) else it }.toTypedArray())

    companion object {
        fun of(@StringRes res: Int, vararg args: Any) = UiText(res, args.toList(), null)
        /** A text that is not ours to translate: what the node or the system said. */
        fun raw(s: String) = UiText(0, emptyList(), s)
    }
}

/** An error whose message is for the person, in their language. */
class UserFacing(val text: UiText) : Exception("user-facing error") {
    constructor(@StringRes res: Int, vararg args: Any) : this(UiText.of(res, *args))
}

/** What went wrong, as a text for the person. */
fun Throwable.asText(): UiText = (this as? UserFacing)?.text ?: UiText.raw(Node.message(this))

/** Something that happens once (a login that succeeded): seen by one observer, not again after a rotation. */
class Event<T>(private val value: T) {
    private var taken = false
    fun take(): T? = if (taken) null else { taken = true; value }
}

/** A string of the app's resources. */
fun Context.s(@StringRes id: Int, vararg args: Any): String = getString(id, *args)
