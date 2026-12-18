package fr.sentiens.amana.gallery

import fr.sentiens.amana.core.*
import fr.sentiens.amana.files.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.content.Context
import android.net.ConnectivityManager
import java.io.File

/**
 * What brings thumbnails before the screen asks for them: the ones near the scroll, and then the
 * whole library, quietly, while the phone is on an unmetered network. [Thumbs] draws what is asked
 * for at once; this fills the disk behind it.
 */
object ThumbPreloader {
    private val aheadLock = Object()
    private val near = ArrayDeque<Triple<Context, String, String>>() // context, space, stem: the newest first
    private var everything: Everything? = null

    /** The whole library, to bring over little by little: first the previews, then the small thumbnails. */
    private class Everything(val ctx: Context, val account: String, val space: String, val stems: List<String>) {
        var cursorMicro = 0
        var cursorSmall = 0
        var passes = 0
        /** A full look found every small thumbnail on the disk: no other is needed until the library changes. */
        var settled = false
        /** What may still be written to the cache before it reaches its limit. */
        var budget = -1L
    }

    /** The pictures near the scroll, to have ready before the screen gets to them. */
    fun prefetch(ctx: Context, space: String, stems: List<String>) {
        val app = ctx.applicationContext
        synchronized(aheadLock) {
            // The nearest to the screen come out first: they are put at the front last.
            stems.asReversed().forEach { near.addFirst(Triple(app, space, it)) }
            while (near.size > 600) near.removeLast()
            aheadLock.notifyAll()
        }
    }

    /** All the pictures of the space, quietly in the background: the whole library is on the phone before it is scrolled to. */
    fun preloadAll(ctx: Context, space: String, stems: List<String>) {
        val app = ctx.applicationContext
        synchronized(aheadLock) {
            val now = everything
            if (now != null && now.space == space && now.account == Accounts.activeId(app) && now.stems.size == stems.size) return
            everything = Everything(app, Accounts.activeId(app), space, stems)
            aheadLock.notifyAll()
        }
    }

    private fun unmetered(ctx: Context) =
        (ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager)?.isActiveNetworkMetered != true

    init {
        Thread({
            while (true) {
                val worked = runCatching { background() }.getOrElse { Thread.sleep(10_000); false }
                if (!worked) synchronized(aheadLock) { aheadLock.wait(5_000) }
                else Thread.sleep(40) // not to keep the node, or the link, busy
            }
        }, "thumbs-background").apply { isDaemon = true; priority = Thread.MIN_PRIORITY }.start()
    }

    /** One batch for the background: true if there was something to do. */
    private fun background(): Boolean {
        val all = synchronized(aheadLock) { everything }
        // The background waits for the screen: what is shown comes first.
        if (Thumbs.busy()) { Thread.sleep(200); return true }
        // The pictures near the scroll.
        val ahead = synchronized(aheadLock) {
            val list = mutableListOf<Triple<Context, String, String>>()
            while (near.isNotEmpty() && list.size < Thumbs.BATCH) list += near.removeFirst()
            list
        }
        if (ahead.isNotEmpty()) {
            val (ctx, space) = ahead.first().let { it.first to it.second }
            val account = Accounts.activeId(ctx)
            val stems = ahead.filter { it.second == space }.map { it.third }.distinct()
                .filter { Thumbs.fileFor(ctx, account, space, it, 256) == null && Thumbs.missing["$account/$space/$it"] == null }
            if (stems.isNotEmpty()) Thumbs.fetchSmall(ctx, account, space, stems)
            return true
        }
        if (all == null || Accounts.activeId(all.ctx) != all.account) return false
        val ctx = all.ctx
        fun skip(stem: String) = Thumbs.missing["${all.account}/${all.space}/$stem"] != null
        // Then the small thumbnails, newest first, while there is room for them: not on mobile data.
        if (!unmetered(ctx)) return false
        if (all.budget < 0) all.budget = (CacheSettings.limit(ctx, CacheSettings.Kind.THUMBNAILS) * 9 / 10 - Disk.size(File(ctx.cacheDir, "thumbs"))).coerceAtLeast(0)
        while (all.cursorSmall < all.stems.size && all.budget > 0) {
            val start = all.cursorSmall
            val need = mutableListOf<String>()
            while (all.cursorSmall < all.stems.size && need.size < Thumbs.BATCH) {
                val stem = all.stems[all.cursorSmall++]
                if (Thumbs.fileFor(ctx, all.account, all.space, stem, 256) == null && !skip(stem)) need += stem
            }
            if (need.isEmpty()) continue
            val written = Thumbs.fetchSmall(ctx, all.account, all.space, need)
            if (written == 0L && need.any { !skip(it) && !Thumbs.fileSmall(ctx, all.account, all.space, it).exists() }) {
                // The node did not answer: the same batch again, after a pause.
                all.cursorSmall = start; Thread.sleep(5_000)
            }
            all.budget -= written
            return true
        }
        // No room left for the small thumbnails of the rest: their previews, which weigh nothing, so
        // that no cell of the grid is ever empty.
        if (all.budget <= 0) {
            val previews = MicroPreviews.of(ctx, all.account, all.space)
            val start = all.cursorMicro
            val need = mutableListOf<String>()
            while (all.cursorMicro < all.stems.size && need.size < Thumbs.BATCH) {
                val stem = all.stems[all.cursorMicro++]
                if (!previews.has(stem) && !skip(stem)) need += stem
            }
            if (need.isNotEmpty()) {
                if (!Thumbs.fetch(ctx, all.account, all.space, need, 32)) { all.cursorMicro = start; Thread.sleep(5_000) }
                return true
            }
        }
        // What a full reply left out: another pass over the library, a few times at most.
        if (all.budget > 0 && all.passes < 3 && !all.settled) {
            if (all.stems.any { Thumbs.fileFor(ctx, all.account, all.space, it, 256) == null && !skip(it) }) {
                all.passes++; all.cursorSmall = 0; return true
            }
            // Nothing is missing: not looked for again (that is a file lookup per picture, every few seconds).
            all.settled = true
        }
        return false
    }
}
