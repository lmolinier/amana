package fr.sentiens.amana

import android.content.Context
import android.os.Handler
import android.os.Looper
import java.util.concurrent.Executors
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.AmanaException

/** One connection to the node for the screens, and the way to use it off the main thread. */
object Node {
    private val pool = Executors.newFixedThreadPool(4)
    private val main = Handler(Looper.getMainLooper())
    private var client: AmanaClient? = null

    @Synchronized
    fun client(c: Context): AmanaClient = client ?: Config.connect(c).also { client = it }

    /** Forgets the connection (the ticket changed, or the link broke): the next call reconnects. */
    @Synchronized
    fun reset() { client = null }

    /** Runs `work` on a background thread, then `done` on the main one. */
    fun <T> async(c: Context, work: (AmanaClient) -> T, done: (Result<T>) -> Unit) {
        val app = c.applicationContext
        pool.execute {
            val r = runCatching { work(client(app)) }
            if (r.exceptionOrNull() is AmanaException.Network) reset()
            main.post { done(r) }
        }
    }

    fun message(e: Throwable): String = e.message?.takeIf { it.isNotBlank() } ?: e.javaClass.simpleName
}
