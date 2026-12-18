package fr.sentiens.amana.gallery

import fr.sentiens.amana.core.*
import fr.sentiens.amana.files.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.drawable.Drawable
import android.util.LruCache
import android.widget.ImageView
import java.io.File
import java.util.Collections
import java.util.concurrent.Executors
import uniffi.amana_ffi.AmanaException

/**
 * Thumbnails, on three levels so that a grid is never empty and never slow:
 *
 * - a **micro preview** (32 px, about 600 bytes) of every picture, kept in one file per space and
 *   in memory: the grid is coloured at once, before anything else has arrived;
 * - the **small thumbnail** (256 px, about 12 KB), which is what a grid of four or more columns
 *   shows. They are asked of the node a screenful at a time (one round trip for up to 96), and,
 *   in the background, for the whole library: the pictures near the scroll first, then the rest;
 * - the thumbnail **as the node stores it** (512 px), for a grid of two or three columns, and for
 *   nodes that do not know the grouped request.
 *
 * What the screen asks for is shown as soon as it is known: from memory at once, from disk off the
 * main thread, from the node last. Requests to the node are served newest first (what is on screen
 * now, not what was scrolled past), and one whose picture is no longer wanted by its view is
 * dropped before it costs a round trip.
 */
object Thumbs {
    private val mem = object : LruCache<String, Bitmap>((Runtime.getRuntime().maxMemory() / 6 / 1024).toInt()) {
        override fun sizeOf(key: String, value: Bitmap) = value.byteCount / 1024
    }

    /** Thumbnails the node did not have, and when it was asked: it makes them later, so ask again after a while. */
    internal val missing: MutableMap<String, Long> = Collections.synchronizedMap(object : LinkedHashMap<String, Long>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Long>) = size > MAX_MISSING
    })
    private const val MAX_MISSING = 20_000
    private const val RETRY_MISSING_MS = 5 * 60 * 1000L

    /**
     * The cells that show an icon for want of a thumbnail: they ask again by themselves, after 15
     * seconds, then 45, then 2 minutes, then every 5, for as long as the cell shows that picture
     * (the node makes thumbnails in its own time, and may not have been reachable). A thumbnail that
     * arrives ends it.
     */
    private class Retry(val view: java.lang.ref.WeakReference<ImageView>, val ctx: Context, val space: String, val stem: String, val placeholder: Drawable?, val px: Int)
    private val attempts = HashMap<String, Retry>()
    private var round = 0
    private var scheduled = false
    private val RETRY_DELAYS = longArrayOf(15_000, 45_000, 120_000, 300_000)
    private const val MAX_ROUNDS = 12

    private fun scheduleRetry() {
        val delay = synchronized(attempts) {
            if (scheduled || attempts.isEmpty() || round >= MAX_ROUNDS) return
            scheduled = true
            RETRY_DELAYS[minOf(round, RETRY_DELAYS.size - 1)]
        }
        Background.main.postDelayed({ retryRound() }, delay)
    }

    /** On the main thread: the cells still showing a missing picture ask for it again. */
    private fun retryRound() {
        val due = synchronized(attempts) {
            scheduled = false; round++
            attempts.entries.map { it.key to it.value }.also { attempts.clear() }
        }
        for ((key, r) in due) {
            val view = r.view.get() ?: continue
            if (view.tag != key) continue // the cell shows another picture now
            missing.remove(key.substringBefore('@'))
            load(r.ctx, r.space, r.stem, view, r.placeholder, r.px)
        }
    }
    internal const val BATCH = 96

    /** The views waiting for a thumbnail, by key: one download serves all of them. */
    private val waiting = HashMap<String, MutableList<ImageView>>()
    private val disk = Executors.newFixedThreadPool(2)

    /** The sizes a bitmap is kept at: the smallest that is not blurred in a cell of `px` pixels. */
    fun tierFor(px: Int) = when { px <= 192 -> 128; px <= 320 -> 256; else -> 512 }

    fun forget(space: String) { missing.keys.removeAll { it.contains("/$space/") } }

    fun forgetAccount(ctx: Context, account: String) {
        File(ctx.cacheDir, "thumbs/$account").deleteRecursively()
        File(ctx.cacheDir, "micro/$account").deleteRecursively()
        File(ctx.cacheDir, "orig/$account").deleteRecursively()
        MicroPreviews.forgetAccount(account)
    }

    // ---- Showing ---------------------------------------------------------------------------

    /** Shows the thumbnail of `stem` in `into` (a cell of about `px` pixels): its micro preview until it is there. */
    fun load(ctx: Context, space: String, stem: String, into: ImageView, placeholder: Drawable?, px: Int = 360) {
        val account = Accounts.activeId(ctx)
        val base = "$account/$space/$stem"
        // The same picture at another size is another bitmap: one made for a small cell is not
        // good enough for a large one, nor one for a large cell worth its memory in a small one.
        val tier = tierFor(px)
        val key = "$base@$tier"
        into.tag = key
        mem.get(key)?.let { into.setImageBitmap(it); return }
        val preview = MicroPreviews.of(ctx, account, space).preview(ctx, stem)
        val isMissing = missing[base]?.let { System.currentTimeMillis() - it < RETRY_MISSING_MS } == true
        if (preview != null) into.setImageDrawable(preview)
        else into.setImageDrawable(if (isMissing && placeholder != null) withIcon(ctx, placeholder) else placeholder)
        val app = ctx.applicationContext
        synchronized(attempts) { attempts[key] = Retry(java.lang.ref.WeakReference(into), app, space, stem, placeholder, px) }
        if (isMissing) { scheduleRetry(); return }
        synchronized(waiting) {
            val views = waiting[key]
            if (views != null) { views.add(into); return }
            waiting[key] = mutableListOf(into)
        }
        disk.execute {
            val bitmap = fromDisk(app, account, space, stem, key, tier)
            if (bitmap != null) return@execute done(key, bitmap)
            // Not on the phone: asked of the node, with the others of the screen.
            urgent(Req(app, account, space, stem, tier, key, base))
        }
    }

    /** `base` with a picture icon in the middle: what a cell shows when there is nothing to show. */
    private fun withIcon(ctx: Context, base: Drawable): Drawable {
        if (base is android.graphics.drawable.LayerDrawable) return base
        val icon = ctx.getDrawable(R.drawable.ic_image)?.mutate()?.also { it.setTint(ctx.col(R.color.muted)) } ?: return base
        val size = ctx.dp(28)
        return android.graphics.drawable.LayerDrawable(arrayOf(base, icon)).also {
            it.setLayerSize(1, size, size)
            it.setLayerGravity(1, android.view.Gravity.CENTER)
        }
    }

    private fun wanted(key: String): Boolean = synchronized(waiting) {
        val views = waiting[key] ?: return false
        views.removeAll { it.tag != key }
        if (views.isEmpty()) { waiting.remove(key); false } else true
    }

    private fun done(key: String, bitmap: Bitmap?) {
        val views = synchronized(waiting) { waiting.remove(key) } ?: return
        if (bitmap != null) synchronized(attempts) { attempts.remove(key); round = 0 }
        if (bitmap == null) {
            scheduleRetry()
            // The node has no thumbnail for it: an icon in the cell rather than an empty one.
            if (missing[key.substringBefore('@')] != null) views.forEach { v ->
                v.post { if (v.tag == key) v.drawable?.let { d -> v.setImageDrawable(withIcon(v.context, d)) } }
            }
            return
        }
        views.forEach { v -> v.post { if (v.tag == key) v.setImageBitmap(bitmap) } }
    }

    // ---- Files -----------------------------------------------------------------------------

    /** The thumbnail as the node stores it (512 px); where thumbnails were kept before the other size. */
    private fun fileFull(ctx: Context, account: String, space: String, stem: String) =
        File(ctx.cacheDir, "thumbs/$account/${space.replace('/', '_')}/$stem.jpg")

    internal fun fileSmall(ctx: Context, account: String, space: String, stem: String) =
        File(ctx.cacheDir, "thumbs/$account/${space.replace('/', '_')}/s256/$stem.jpg")

    /** What a cell of this tier can be drawn from: the small one is enough up to 256, the full one always. */
    internal fun fileFor(ctx: Context, account: String, space: String, stem: String, tier: Int) =
        listOfNotNull(
            if (tier <= 256) fileSmall(ctx, account, space, stem) else null,
            fileFull(ctx, account, space, stem),
        ).firstOrNull { it.exists() }

    private fun fromDisk(ctx: Context, account: String, space: String, stem: String, key: String, tier: Int): Bitmap? {
        val f = fileFor(ctx, account, space, stem, tier) ?: return null
        return decode(f, tier)?.also { mem.put(key, it); f.setLastModified(System.currentTimeMillis()) } ?: run { f.delete(); null }
    }

    private fun store(file: File, bytes: ByteArray) {
        file.writeAtomic(bytes)
    }

    /** The picture at about `px` pixels: no more than the cell needs is kept in memory. */
    private fun decode(f: File, px: Int): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(f.path, bounds)
        var sample = 1
        while (bounds.outWidth / (sample * 2) >= px && bounds.outHeight / (sample * 2) >= px) sample *= 2
        return BitmapFactory.decodeFile(f.path, BitmapFactory.Options().apply { inSampleSize = sample })
    }

    // ---- Asking the node: what is on screen ------------------------------------------------

    private class Req(val ctx: Context, val account: String, val space: String, val stem: String, val tier: Int, val key: String, val base: String) {
        var tries = 0
        val group get() = "$account/$space/${sizeFor(tier)}"
    }

    /** The size asked of the node for a bitmap tier: the small thumbnail up to 256, the stored one above. */
    private fun sizeFor(tier: Int) = if (tier <= 256) 256 else 0

    private val urgentLock = Object()
    private val urgentQueue = ArrayDeque<Req>() // the newest first
    private val inFlight = java.util.concurrent.atomic.AtomicInteger()
    @Volatile private var batchesDownUntil = 0L

    init {
        repeat(3) { n ->
            Thread({ while (true) runCatching { serve() } }, "thumbs-urgent-$n").apply { isDaemon = true }.start()
        }
    }

    private fun urgent(r: Req) = synchronized(urgentLock) { urgentQueue.addFirst(r); urgentLock.notifyAll() }

    internal fun busy() = synchronized(urgentLock) { urgentQueue.isNotEmpty() } || inFlight.get() > 0

    private fun serve() {
        val batch = synchronized(urgentLock) {
            while (urgentQueue.isEmpty()) urgentLock.wait()
            inFlight.incrementAndGet()
            null
        } ?: run {
            // A moment for the cells of one screen to ask, so they go in one request.
            Thread.sleep(12)
            synchronized(urgentLock) {
                val list = mutableListOf<Req>()
                if (urgentQueue.isNotEmpty()) {
                    val first = urgentQueue.removeFirst()
                    list += first
                    val it = urgentQueue.iterator()
                    while (it.hasNext() && list.size < BATCH) { val r = it.next(); if (r.group == first.group) { list += r; it.remove() } }
                }
                list
            }
        }
        try { process(batch.filter { wanted(it.key) }) } finally { inFlight.decrementAndGet() }
    }

    private fun process(batch: List<Req>) {
        if (batch.isEmpty()) return
        val first = batch.first()
        val ctx = first.ctx
        if (Accounts.activeId(ctx) != first.account) { batch.forEach { done(it.key, null) }; return }
        val size = sizeFor(first.tier)
        val stems = batch.map { it.stem }.distinct()
        if (System.currentTimeMillis() < batchesDownUntil) return batch.forEach { done(it.key, null) }
        val result = try {
            Node.client(ctx).thumbnails(first.space, stems, size.toUShort())
        } catch (e: AmanaException.Network) {
            return batch.forEach { done(it.key, null) } // unreachable: the cells ask again when scrolled to
        } catch (e: Exception) {
            // A node that does not know the grouped request: not asked again for a while.
            batchesDownUntil = System.currentTimeMillis() + 10 * 60 * 1000L
            return batch.forEach { done(it.key, null) }
        }
        trimSometimes(ctx)
        val byStem = result.found.associateBy { it.hash }
        if (size == 256) {
            val previews = MicroPreviews.of(ctx, first.account, first.space)
            previews.add(result.found.filter { !previews.has(it.hash) }.mapNotNull { d -> MicroPreviews.from(d.jpeg)?.let { d.hash to it } })
        }
        val gone = result.missing.toSet()
        batch.forEach { r ->
            val data = byStem[r.stem]
            when {
                data != null -> {
                    val file = if (size == 0) fileFull(ctx, r.account, r.space, r.stem) else fileSmall(ctx, r.account, r.space, r.stem)
                    if (!file.exists()) store(file, data.jpeg)
                    done(r.key, decode(file, r.tier)?.also { mem.put(r.key, it) })
                }
                r.stem in gone -> { missing[r.base] = System.currentTimeMillis(); done(r.key, null) }
                // Left out because the reply was full: next round.
                r.tries < 3 -> { r.tries++; urgent(r) }
                else -> done(r.key, null)
            }
        }
    }

    /** Brings small thumbnails to the disk; the bytes that were written. */
    internal fun fetchSmall(ctx: Context, account: String, space: String, stems: List<String>): Long {
        if (!fetch(ctx, account, space, stems, 256)) return 0L
        return stems.sumOf { fileSmall(ctx, account, space, it).takeIf { f -> f.exists() }?.length() ?: 0L }
    }

    /** One grouped request for the background: whether the node answered. */
    internal fun fetch(ctx: Context, account: String, space: String, stems: List<String>, size: Int): Boolean {
        if (Accounts.activeId(ctx) != account || System.currentTimeMillis() < batchesDownUntil) return false
        val result = try {
            Node.client(ctx).thumbnails(space, stems, size.toUShort())
        } catch (e: AmanaException.Network) {
            return false
        } catch (e: Exception) {
            batchesDownUntil = System.currentTimeMillis() + 10 * 60 * 1000L
            return false
        }
        val now = System.currentTimeMillis()
        result.missing.forEach { missing["$account/$space/$it"] = now }
        if (size == 32) MicroPreviews.of(ctx, account, space).add(result.found.map { it.hash to it.jpeg })
        else {
            result.found.forEach { d -> fileSmall(ctx, account, space, d.hash).let { if (!it.exists()) store(it, d.jpeg) } }
            // Their previews come with them, made here: the grid keeps its colours when the cache lets go of the thumbnails.
            val previews = MicroPreviews.of(ctx, account, space)
            previews.add(result.found.filter { !previews.has(it.hash) }.mapNotNull { d -> MicroPreviews.from(d.jpeg)?.let { d.hash to it } })
        }
        // What the reply left out (it was full) is asked for again by the next round.
        return true
    }

    @Volatile private var lastTrim = 0L

    /** At most once a minute: walking the folder at each batch would cost more than it saves. */
    private fun trimSometimes(ctx: Context) {
        val now = System.currentTimeMillis()
        if (now - lastTrim < 60_000) return
        lastTrim = now
        CacheSettings.trim(ctx, CacheSettings.Kind.THUMBNAILS)
    }

    /** Applies a limit that has just been lowered, for the caches this object keeps. */
    fun trimNow(ctx: Context, kind: CacheSettings.Kind) {
        disk.execute {
            CacheSettings.trim(ctx, kind)
            if (kind == CacheSettings.Kind.THUMBNAILS) lastTrim = 0
        }
    }

    /** What is in memory about the thumbnails on the disk, after the disk was emptied. */
    fun forgetCaches() { MicroPreviews.clear(); mem.evictAll(); missing.clear() }
}
