package fr.sentiens.amana.core

import fr.sentiens.amana.ui.*
import android.os.Handler
import android.os.Looper
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * Where work off the main thread runs, and the way back to it: one place instead of a thread (or a
 * pool) made at each call. Calls to the node go through [Node.async], which adds the account check.
 */
object Background {
    private fun pool(name: String, size: Int?): ExecutorService {
        val factory = java.util.concurrent.ThreadFactory { r -> Thread(r, name).apply { isDaemon = true } }
        return if (size == null) Executors.newCachedThreadPool(factory) else Executors.newFixedThreadPool(size, factory)
    }

    /** The main thread, to post to once (a screen that must cancel what it posted has a handler of its own). */
    val main = Handler(Looper.getMainLooper())

    /** Short work that is not about the node: the disk, the phone's media, a key. */
    val io: ExecutorService = pool("amana-io", null)

    /** Several calls to the node at once for one job (four at a time): not [Node]'s own threads, which wait for this job. */
    val parallel: ExecutorService = pool("amana-parallel", 4)
}
