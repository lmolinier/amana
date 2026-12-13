package fr.sentiens.amana

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.media.ExifInterface
import android.net.ConnectivityManager
import android.util.LruCache
import android.widget.ImageView
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileOutputStream
import java.util.Collections
import java.util.concurrent.ConcurrentHashMap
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
    private val missing: MutableMap<String, Long> = Collections.synchronizedMap(HashMap())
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
        android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({ retryRound() }, delay)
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
    private const val BATCH = 96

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
        micros.keys.removeAll { it.startsWith("$account/") }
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
        val preview = micro(ctx, account, space).preview(ctx, stem)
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

    private fun fileSmall(ctx: Context, account: String, space: String, stem: String) =
        File(ctx.cacheDir, "thumbs/$account/${space.replace('/', '_')}/s256/$stem.jpg")

    /** What a cell of this tier can be drawn from: the small one is enough up to 256, the full one always. */
    private fun fileFor(ctx: Context, account: String, space: String, stem: String, tier: Int) =
        listOfNotNull(
            if (tier <= 256) fileSmall(ctx, account, space, stem) else null,
            fileFull(ctx, account, space, stem),
        ).firstOrNull { it.exists() }

    private fun fromDisk(ctx: Context, account: String, space: String, stem: String, key: String, tier: Int): Bitmap? {
        val f = fileFor(ctx, account, space, stem, tier) ?: return null
        return decode(f, tier)?.also { mem.put(key, it); f.setLastModified(System.currentTimeMillis()) } ?: run { f.delete(); null }
    }

    private fun store(file: File, bytes: ByteArray) {
        file.parentFile?.mkdirs()
        val part = File(file.parentFile, ".${file.name}.${Thread.currentThread().id}.part")
        try {
            part.writeBytes(bytes)
            if (!part.renameTo(file)) part.delete()
        } finally { part.delete() }
    }

    /** The picture at about `px` pixels: no more than the cell needs is kept in memory. */
    private fun decode(f: File, px: Int): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(f.path, bounds)
        var sample = 1
        while (bounds.outWidth / (sample * 2) >= px && bounds.outHeight / (sample * 2) >= px) sample *= 2
        return BitmapFactory.decodeFile(f.path, BitmapFactory.Options().apply { inSampleSize = sample })
    }

    // ---- Micro previews --------------------------------------------------------------------

    /** The micro previews of a space: all in one file (`stem`, size, JPEG, one after the other), all in memory. */
    private class Micro(val file: File) {
        private val bytes = ConcurrentHashMap<String, ByteArray>()
        @Volatile private var loaded = false
        private val decoded = LruCache<String, Drawable.ConstantState>(3000)

        /** Counts what is read through it: where the last whole record ends. */
        private class Counting(input: java.io.InputStream) : java.io.FilterInputStream(input) {
            var count = 0L
            override fun read(): Int = super.read().also { if (it >= 0) count++ }
            override fun read(b: ByteArray, off: Int, len: Int): Int = super.read(b, off, len).also { if (it > 0) count += it }
        }

        init {
            val loader = Executors.newSingleThreadExecutor { r -> Thread(r, "micro-load").apply { isDaemon = true } }
            loader.execute {
                runCatching {
                    if (file.exists()) {
                        var whole = 0L
                        Counting(file.inputStream().buffered()).use { counted ->
                            val i = DataInputStream(counted)
                            while (true) {
                                val stem = runCatching { i.readUTF() }.getOrNull() ?: break
                                val data = runCatching { ByteArray(i.readInt()).also { i.readFully(it) } }.getOrNull() ?: break
                                bytes[stem] = data
                                whole = counted.count
                            }
                        }
                        // A record cut short (the app was killed while writing): what is appended
                        // after it would be read as part of it, and nothing after it would come back.
                        if (whole < file.length()) java.io.RandomAccessFile(file, "rw").use { it.setLength(whole) }
                    }
                }
                loaded = true
                loader.shutdown() // not a thread kept for the life of the process, for each space
            }
        }

        fun has(stem: String) = bytes.containsKey(stem)

        /** The preview as a drawable, smoothed when it is stretched; null if there is none (yet). */
        fun preview(ctx: Context, stem: String): Drawable? {
            decoded.get(stem)?.let { return it.newDrawable(ctx.resources) }
            val data = bytes[stem] ?: return null
            val bitmap = BitmapFactory.decodeByteArray(data, 0, data.size) ?: return null
            val drawable = BitmapDrawable(ctx.resources, bitmap).apply { isFilterBitmap = true }
            decoded.put(stem, drawable.constantState)
            return drawable
        }

        @Synchronized
        fun add(found: List<Pair<String, ByteArray>>) {
            if (found.isEmpty()) return
            file.parentFile?.mkdirs()
            DataOutputStream(FileOutputStream(file, true).buffered()).use { o ->
                found.forEach { (stem, data) ->
                    if (bytes.putIfAbsent(stem, data) == null) { o.writeUTF(stem); o.writeInt(data.size); o.write(data) }
                }
            }
        }
    }

    private val micros = ConcurrentHashMap<String, Micro>()

    private fun micro(ctx: Context, account: String, space: String): Micro =
        micros.getOrPut("$account/$space") { Micro(File(ctx.cacheDir, "micro/$account/${space.replace('/', '_')}.bin")) }

    /** A 32 px JPEG made from a thumbnail. */
    private fun previewOf(jpeg: ByteArray): ByteArray? {
        val small = BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size, BitmapFactory.Options().apply { inSampleSize = 8 }) ?: return null
        return java.io.ByteArrayOutputStream().also { small.compress(Bitmap.CompressFormat.JPEG, 45, it); small.recycle() }.toByteArray()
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

    private fun busy() = synchronized(urgentLock) { urgentQueue.isNotEmpty() } || inFlight.get() > 0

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
            val previews = micro(ctx, first.account, first.space)
            previews.add(result.found.filter { !previews.has(it.hash) }.mapNotNull { d -> previewOf(d.jpeg)?.let { d.hash to it } })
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

    // ---- Asking the node: ahead of the screen, and the whole library -----------------------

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
        if (busy()) { Thread.sleep(200); return true }
        // The pictures near the scroll.
        val ahead = synchronized(aheadLock) {
            val list = mutableListOf<Triple<Context, String, String>>()
            while (near.isNotEmpty() && list.size < BATCH) list += near.removeFirst()
            list
        }
        if (ahead.isNotEmpty()) {
            val (ctx, space) = ahead.first().let { it.first to it.second }
            val account = Accounts.activeId(ctx)
            val stems = ahead.filter { it.second == space }.map { it.third }.distinct()
                .filter { fileFor(ctx, account, space, it, 256) == null && missing["$account/$space/$it"] == null }
            if (stems.isNotEmpty()) fetchSmall(ctx, account, space, stems)
            return true
        }
        if (all == null || Accounts.activeId(all.ctx) != all.account) return false
        val ctx = all.ctx
        fun skip(stem: String) = missing["${all.account}/${all.space}/$stem"] != null
        // Then the small thumbnails, newest first, while there is room for them: not on mobile data,
        // unless that is what the user chose.
        if (!unmetered(ctx) && !ctx.getSharedPreferences("gallery-ui", Context.MODE_PRIVATE).getBoolean("preload_mobile", false)) return false
        if (all.budget < 0) all.budget = (CacheSettings.limit(ctx, CacheSettings.Kind.THUMBNAILS) * 9 / 10 - dirSize(File(ctx.cacheDir, "thumbs"))).coerceAtLeast(0)
        while (all.cursorSmall < all.stems.size && all.budget > 0) {
            val start = all.cursorSmall
            val need = mutableListOf<String>()
            while (all.cursorSmall < all.stems.size && need.size < BATCH) {
                val stem = all.stems[all.cursorSmall++]
                if (fileFor(ctx, all.account, all.space, stem, 256) == null && !skip(stem)) need += stem
            }
            if (need.isEmpty()) continue
            val written = fetchSmall(ctx, all.account, all.space, need)
            if (written == 0L && need.any { !skip(it) && !fileSmall(ctx, all.account, all.space, it).exists() }) {
                // The node did not answer: the same batch again, after a pause.
                all.cursorSmall = start; Thread.sleep(5_000)
            }
            all.budget -= written
            return true
        }
        // No room left for the small thumbnails of the rest: their previews, which weigh nothing, so
        // that no cell of the grid is ever empty.
        if (all.budget <= 0) {
            val previews = micro(ctx, all.account, all.space)
            val start = all.cursorMicro
            val need = mutableListOf<String>()
            while (all.cursorMicro < all.stems.size && need.size < BATCH) {
                val stem = all.stems[all.cursorMicro++]
                if (!previews.has(stem) && !skip(stem)) need += stem
            }
            if (need.isNotEmpty()) {
                if (!fetch(ctx, all.account, all.space, need, 32)) { all.cursorMicro = start; Thread.sleep(5_000) }
                return true
            }
        }
        // What a full reply left out: another pass over the library, a few times at most.
        if (all.budget > 0 && all.passes < 3 && !all.settled) {
            if (all.stems.any { fileFor(ctx, all.account, all.space, it, 256) == null && !skip(it) }) {
                all.passes++; all.cursorSmall = 0; return true
            }
            // Nothing is missing: not looked for again (that is a file lookup per picture, every few seconds).
            all.settled = true
        }
        return false
    }

    private fun dirSize(dir: File) = dir.walkTopDown().filter { it.isFile }.sumOf { it.length() }

    /** Brings small thumbnails to the disk; the bytes that were written. */
    private fun fetchSmall(ctx: Context, account: String, space: String, stems: List<String>): Long {
        if (!fetch(ctx, account, space, stems, 256)) return 0L
        return stems.sumOf { fileSmall(ctx, account, space, it).takeIf { f -> f.exists() }?.length() ?: 0L }
    }

    /** One grouped request for the background: whether the node answered. */
    private fun fetch(ctx: Context, account: String, space: String, stems: List<String>, size: Int): Boolean {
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
        if (size == 32) micro(ctx, account, space).add(result.found.map { it.hash to it.jpeg })
        else {
            result.found.forEach { d -> fileSmall(ctx, account, space, d.hash).let { if (!it.exists()) store(it, d.jpeg) } }
            // Their previews come with them, made here: the grid keeps its colours when the cache lets go of the thumbnails.
            val previews = micro(ctx, account, space)
            previews.add(result.found.filter { !previews.has(it.hash) }.mapNotNull { d -> previewOf(d.jpeg)?.let { d.hash to it } })
        }
        // What the reply left out (it was full) is asked for again by the next round.
        return true
    }

    // ---- Originals -------------------------------------------------------------------------

    /**
     * The original file of a picture: the copy on this phone when there is one (a backed-up
     * picture is usually still there: nothing to download), else the one in the cache, downloaded
     * if it is not there yet. The cache is kept within the size the user chose.
     */
    fun originalFile(ctx: Context, c: uniffi.amana_ffi.AmanaClient, space: String, photo: Photo): File {
        LocalCopies.find(ctx, Accounts.activeId(ctx), photo)?.let { return it }
        val file = File(ctx.cacheDir, "orig/${Accounts.activeId(ctx)}/${photo.stem}")
        if (file.exists()) { file.setLastModified(System.currentTimeMillis()); return file }
        file.parentFile?.mkdirs()
        val part = File.createTempFile(".${photo.stem}", ".part", file.parentFile)
        try { c.download(space, photo.path, part.path); if (!part.renameTo(file)) part.delete() } finally { part.delete() }
        trim(File(ctx.cacheDir, "orig"), CacheSettings.limit(ctx, CacheSettings.Kind.ORIGINALS))
        return file
    }

    /** A picture at screen size, from the original, turned the way the camera meant. */
    fun original(ctx: Context, c: uniffi.amana_ffi.AmanaClient, space: String, photo: Photo, max: Int = 2048): Bitmap? {
        val file = originalFile(ctx, c, space, photo)
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        var sample = 1
        while (bounds.outWidth / sample > max * 2 || bounds.outHeight / sample > max * 2) sample *= 2
        val bitmap = BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample }) ?: return null
        val turn = when (runCatching { ExifInterface(file.path).getAttributeInt(ExifInterface.TAG_ORIENTATION, 1) }.getOrDefault(1)) {
            3 -> 180f; 6 -> 90f; 8 -> 270f; else -> 0f
        }
        return if (turn == 0f) bitmap else Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, Matrix().apply { postRotate(turn) }, true)
    }

    @Volatile private var lastTrim = 0L

    /** At most once a minute: walking the folder at each batch would cost more than it saves. */
    private fun trimSometimes(ctx: Context) {
        val now = System.currentTimeMillis()
        if (now - lastTrim < 60_000) return
        lastTrim = now
        trim(File(ctx.cacheDir, "thumbs"), CacheSettings.limit(ctx, CacheSettings.Kind.THUMBNAILS))
    }

    /** Applies a limit that has just been lowered, for the caches this object keeps. */
    fun trimNow(ctx: Context, kind: CacheSettings.Kind) {
        disk.execute {
            val max = CacheSettings.limit(ctx, kind)
            when (kind) {
                CacheSettings.Kind.ORIGINALS -> trim(File(ctx.cacheDir, "orig"), max)
                CacheSettings.Kind.THUMBNAILS -> { trim(File(ctx.cacheDir, "thumbs"), max); lastTrim = 0 }
                CacheSettings.Kind.PREVIEWS -> trim(File(ctx.cacheDir, "preview"), max)
                CacheSettings.Kind.MAPS -> trim(File(ctx.cacheDir, "osm"), max)
            }
        }
    }

    /** What is in memory about the thumbnails on the disk, after the disk was emptied. */
    fun forgetCaches() { micros.clear(); mem.evictAll(); missing.clear() }

    /** Keeps what is under `dir` (a cache) within `max` bytes: the least recently used go first. */
    private fun trim(dir: File, max: Long) = synchronized(trimLock) {
        // Each file's date is read once: files used meanwhile change theirs, and a sort whose keys
        // move under it fails.
        val files = dir.walkTopDown().filter { it.isFile && !it.name.endsWith(".part") }.map { it to it.lastModified() }.toList()
            .sortedByDescending { it.second }
        var total = 0L
        files.forEach { (f, _) -> total += f.length(); if (total > max) f.delete() }
    }

    private val trimLock = Any()
}
