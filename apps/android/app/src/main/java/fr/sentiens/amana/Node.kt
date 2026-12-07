package fr.sentiens.amana

import android.content.Context
import android.os.Handler
import android.os.Looper
import java.util.concurrent.Executors
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.AmanaException

/** One connection to the node of the account in use, for the screens, and the way to use it off the main thread. */
object Node {
    private val pool = Executors.newFixedThreadPool(4)
    private val main = Handler(Looper.getMainLooper())
    private var client: AmanaClient? = null
    private var clientAccount = ""
    /** For texts of the app's own words in an error: set at the first call. */
    @Volatile private var app: Context? = null

    /** The connection to the account in use; another account in use means another connection. */
    @Synchronized
    fun client(c: Context): AmanaClient {
        app = c.applicationContext
        val account = Accounts.activeId(c)
        if (account != clientAccount) { client = null; clientAccount = account }
        return client ?: Config.connect(c).also { client = it }
    }

    /** Forgets the connection (the ticket changed, or the link broke): the next call reconnects. */
    @Synchronized
    fun reset() { client = null }

    /** Thrown when the account in use changed while a call waited: it is not made on the other account. */
    class AccountChanged : Exception("The account in use changed")

    /**
     * Runs `work` on a background thread, then `done` on the main one. The call is made for the
     * account in use when it is asked: if another one is in use by the time it runs, it is not
     * made (and `done` is not called: the screen that asked is gone).
     */
    fun <T> async(c: Context, work: (AmanaClient) -> T, done: (Result<T>) -> Unit) {
        val app = c.applicationContext
        this.app = app
        val account = Accounts.activeId(app)
        pool.execute {
            if (Accounts.activeId(app) != account) return@execute
            var r = runCatching { work(client(app)) }
            // The node restarted and its account is locked again: a new connection unlocks it with
            // the phone's secret, then the call is made once more.
            if (r.exceptionOrNull() is AmanaException.NotAuthorized) {
                reset()
                r = if (Accounts.activeId(app) != account) Result.failure(AccountChanged()) else runCatching { work(client(app)) }
            }
            if (r.exceptionOrNull() is AmanaException.Network) reset()
            if (Accounts.activeId(app) == account) main.post { done(r) }
        }
    }

    /** What to show of an error: the app's own words in the phone's language, else what was said. */
    fun message(e: Throwable): String =
        (e as? UserFacing)?.let { u -> app?.let { u.text.get(it) } }
            ?: e.message?.takeIf { it.isNotBlank() } ?: e.javaClass.simpleName
}
