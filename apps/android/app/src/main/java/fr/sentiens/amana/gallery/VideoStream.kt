package fr.sentiens.amana.gallery

import fr.sentiens.amana.core.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.content.Context
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.os.SystemClock
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.SeekBar
import android.widget.TextView
import uniffi.amana_ffi.AmanaClient

/**
 * What the player reads of a video of a space: the node's chunks that hold the bytes it asks for,
 * not the whole file. The player starts at once and a jump in the video fetches only where it goes.
 */
class SpaceSource(private val c: AmanaClient, private val space: String, private val path: String) : MediaDataSource() {
    private val size: Long = c.openRange(space, path).toLong()

    override fun getSize() = size

    /** The player is waiting for the node right now: a read is in progress. */
    @Volatile var waiting = false
        private set

    /** What the client holds of the file, to show how far it is buffered. */
    fun progress(): uniffi.amana_ffi.RangeProgress? = runCatching { c.rangeProgress(space, path) }.getOrNull()

    /** Brings the bytes from [from] into the client's hold, ahead of the player (what it reads is dropped). Returns how many. */
    fun prefetch(from: Long, len: Int): Int =
        runCatching { c.readRange(space, path, from.toULong(), minOf(len, MAX_READ).toUInt()).size }.getOrDefault(0)

    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
        if (position >= this.size) return -1
        waiting = true
        val got = try { c.readRange(space, path, position.toULong(), minOf(size, MAX_READ).toUInt()) } finally { waiting = false }
        if (got.isEmpty()) return -1
        System.arraycopy(got, 0, buffer, offset, got.size)
        return got.size
    }

    override fun close() {}

    private companion object { const val MAX_READ = 1 shl 20 }
}

/** What a video is read from: its file on this phone when there is one, else the node's chunks. */
sealed class VideoInput {
    class Local(val file: java.io.File) : VideoInput()
    class Remote(val source: SpaceSource) : VideoInput()

    fun close() { if (this is Remote) source.close() }
}

/**
 * A video of a space, played as it arrives, with its own controls along the bottom, as on a video
 * site: play or pause, the position, the bar to jump with, the length and the full screen button.
 */
class VideoStream(ctx: Context, private val input: VideoInput, private val onFullscreen: () -> Unit, private val onFailure: () -> Unit) : FrameLayout(ctx) {
    private val surface = SurfaceView(ctx)
    private val player = MediaPlayer()
    private var ready = false
    private var released = false
    private var dragging = false
    private val playButton: ImageView = control(R.drawable.ic_play) { toggle() }
    private val fullscreenButton: ImageView = control(R.drawable.ic_fullscreen) { onFullscreen() }
    private val position: TextView = clock()
    private val length: TextView = clock()
    private val seek: SeekBar = SeekBar(ctx).apply {
        // Played: the accent; buffered (read ahead of the position): grey; the rest of the track: faint white.
        progressTintList = android.content.res.ColorStateList.valueOf(ctx.col(R.color.accent))
        secondaryProgressTintList = android.content.res.ColorStateList.valueOf(0xFF9E9E9E.toInt())
        progressBackgroundTintList = android.content.res.ColorStateList.valueOf(0x40FFFFFF)
        setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
            override fun onProgressChanged(bar: SeekBar, value: Int, byUser: Boolean) { if (byUser) position.text = clockText(value) }
            override fun onStartTrackingTouch(bar: SeekBar) { dragging = true; removeCallbacks(hide) }
            override fun onStopTrackingTouch(bar: SeekBar) { dragging = false; if (ready) player.seekTo(bar.progress); shown() }
        })
    }
    private val bar = LinearLayout(ctx).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setBackgroundColor(0x99000000.toInt())
        setPadding(ctx.dp(8), ctx.dp(4), ctx.dp(8), ctx.dp(4))
        addView(playButton, LinearLayout.LayoutParams(ctx.dp(44), ctx.dp(44)))
        addView(position)
        addView(seek, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ctx.dp(4); marginEnd = ctx.dp(4) })
        addView(length)
        addView(fullscreenButton, LinearLayout.LayoutParams(ctx.dp(44), ctx.dp(44)))
    }
    /** What the player is doing, under the bar: the buffer, the network, and why it waits. */
    private val stats: TextView = TextView(ctx).apply {
        setTextColor(0xCCFFFFFF.toInt())
        textSize = 11f
        setBackgroundColor(0x99000000.toInt())
        setPadding(ctx.dp(16), ctx.dp(6), ctx.dp(16), 0)
    }
    private val panel = LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL
        visibility = View.GONE
        addView(stats, LinearLayout.LayoutParams(-1, -2))
        addView(bar, LinearLayout.LayoutParams(-1, -2))
    }
    /** The wheel while the video waits for something. */
    private val wheel = ProgressBar(ctx).apply { visibility = View.GONE }
    private var userPaused = false
    /** A video from the network does not start before a few seconds are held: it would stop at once. */
    private var starting = false
    private var startingTicks = 0
    private var lastPosition = -1
    private var stillTicks = 0
    private var lastFetched = 0L
    private var lastFetchedAt = 0L
    private var speed = 0.0
    private val hide: Runnable = Runnable { if (player.isPlayingSafe()) panel.visibility = View.GONE }
    private val tick = object : Runnable {
        override fun run() {
            if (released) return
            clearOfSystemBars()
            refreshStats()
            if (ready && !dragging) { seek.progress = player.currentPosition; position.text = clockText(player.currentPosition) }
            playButton.setImageResource(if (ready && player.isPlaying) R.drawable.ic_pause else R.drawable.ic_play)
            postDelayed(this, TICK_MS)
        }
    }

    init {
        addView(surface, LayoutParams(-1, -1, Gravity.CENTER))
        addView(wheel, LayoutParams(ctx.dp(48), ctx.dp(48), Gravity.CENTER))
        addView(panel, LayoutParams(-1, -2, Gravity.BOTTOM))
        when (input) {
            is VideoInput.Local -> player.setDataSource(input.file.path)
            is VideoInput.Remote -> player.setDataSource(input.source)
        }
        player.setOnPreparedListener {
            ready = true
            seek.max = it.duration
            length.text = clockText(it.duration)
            fit(it.videoWidth, it.videoHeight)
            val remote = (input as? VideoInput.Remote)?.source
            if (remote == null) it.start() else { starting = true; startReadAhead(remote) }
            shown()
        }
        player.setOnVideoSizeChangedListener { _, w, h -> fit(w, h) }
        player.setOnCompletionListener { panel.visibility = View.VISIBLE; removeCallbacks(hide) }
        player.setOnErrorListener { _, _, _ -> if (!released) onFailure(); true }
        surface.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) {
                if (released) return
                player.setDisplay(holder)
                if (!ready) player.prepareAsync()
            }
            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}
            override fun surfaceDestroyed(holder: SurfaceHolder) { if (!released) runCatching { player.setDisplay(null) } }
        })
        setOnClickListener {
            if (!ready) return@setOnClickListener
            if (panel.visibility == View.VISIBLE) { removeCallbacks(hide); panel.visibility = View.GONE } else shown()
        }
        post(tick)
    }

    private fun control(icon: Int, click: () -> Unit): ImageView = ImageView(context).apply {
        setImageResource(icon)
        scaleType = ImageView.ScaleType.CENTER_INSIDE
        setPadding(context.dp(10), context.dp(10), context.dp(10), context.dp(10))
        setColorFilter(0xFFFFFFFF.toInt())
        setOnClickListener { click(); shown() }
    }

    private fun clock(): TextView = TextView(context).apply { setTextColor(0xFFFFFFFF.toInt()); textSize = 12f; text = clockText(0) }

    private fun clockText(ms: Int): String {
        val s = ms / 1000
        return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
    }

    private fun MediaPlayer.isPlayingSafe() = ready && !released && isPlaying

    /**
     * What the buffer holds ahead of the position (the grey part of the bar), how fast the network
     * brings the file and, when the picture is stuck, whether it waits for
     * the network or for the phone.
     */
    private fun refreshStats() {
        if (!ready) return
        val duration = player.duration.coerceAtLeast(1)
        val at = player.currentPosition
        val remote = (input as? VideoInput.Remote)?.source
        val parts = ArrayList<String>()
        var aheadMs = Int.MAX_VALUE
        if (remote == null) {
            seek.secondaryProgress = seek.max
        } else {
            val p = remote.progress()
            if (p != null && p.size > 0UL) {
                val size = p.size.toLong()
                val byte = at.toLong() * size / duration
                var end = byte
                for (i in p.heldStarts.indices) if (p.heldStarts[i].toLong() <= byte && byte < p.heldEnds[i].toLong()) end = p.heldEnds[i].toLong()
                val bufferedTo = (end * duration / size).toInt().coerceIn(0, duration)
                seek.secondaryProgress = bufferedTo
                aheadMs = bufferedTo - at
                parts += if (end >= size) context.s(R.string.video_buffer_full) else context.s(R.string.video_buffer, aheadMs.coerceAtLeast(0) / 1000)
                if (starting && (end >= size || aheadMs >= START_MS)) beginPlaying()
                val now = SystemClock.elapsedRealtime()
                if (lastFetchedAt != 0L && now > lastFetchedAt) {
                    val rate = (p.fetched.toLong() - lastFetched) * 1000.0 / (now - lastFetchedAt)
                    speed = if (speed == 0.0) rate else speed * 0.5 + rate * 0.5
                }
                lastFetched = p.fetched.toLong()
                lastFetchedAt = now
                if (speed >= 50_000) parts += context.s(R.string.video_speed, "%.1f".format(speed / 1_000_000))
            }
        }
        val dropped = runCatching { player.metrics?.getInt("android.media.mediaplayer.framesDropped", 0) ?: 0 }.getOrDefault(0)
        if (dropped > 0) parts += context.s(R.string.video_dropped, dropped)
        // Playing, but the picture has not moved for a second: what is it waiting for?
        if (starting && ++startingTicks > START_GIVE_UP_TICKS) beginPlaying()
        stillTicks = if (!userPaused && player.isPlaying && at == lastPosition) stillTicks + 1 else 0
        lastPosition = at
        val stuck = stillTicks >= 2
        wheel.visibility = if (stuck || starting) View.VISIBLE else View.GONE
        if (starting) {
            parts.add(0, context.s(R.string.video_wait_network))
            panel.visibility = View.VISIBLE
        } else if (stuck) {
            val network = remote != null && (remote.waiting || aheadMs < 500)
            parts.add(0, context.s(if (network) R.string.video_wait_network else R.string.video_wait_decoder))
            panel.visibility = View.VISIBLE
        }
        stats.text = parts.joinToString("  ·  ")
    }

    /** The few seconds are held (or the file is): the video starts. */
    private fun beginPlaying() {
        if (!starting) return
        starting = false
        if (!userPaused && ready && !released) { player.start(); shown() }
    }

    /**
     * Keeps the client's hold [READ_AHEAD_MS] ahead of the position, whatever the player reads on
     * its own: this is what the grey part of the bar shows, and what lets the video start and go on.
     */
    private fun startReadAhead(source: SpaceSource) {
        Thread {
            while (!released) {
                val p = source.progress()
                val duration = runCatching { player.duration }.getOrDefault(0)
                val at = runCatching { player.currentPosition }.getOrNull()
                if (p == null || p.size == 0UL || duration <= 0 || at == null) { Thread.sleep(300); continue }
                val size = p.size.toLong()
                val byte = at.toLong() * size / duration
                var end = byte
                for (i in p.heldStarts.indices) if (p.heldStarts[i].toLong() <= byte && byte < p.heldEnds[i].toLong()) end = p.heldEnds[i].toLong()
                val target = minOf(size, (at + READ_AHEAD_MS).toLong() * size / duration)
                val got = if (end < target) source.prefetch(end, (target - end).coerceAtMost(1L shl 20).toInt()) else 0
                if (got == 0) Thread.sleep(300)
            }
        }.apply { isDaemon = true; name = "video-read-ahead" }.start()
    }

    private fun toggle() {
        if (!ready) return
        if (starting) { starting = false; userPaused = false; player.start(); return }
        if (player.isPlaying) { userPaused = true; player.pause() } else { userPaused = false; player.start() }
    }

    /** The controls are shown, and hidden again after a few seconds of playing. */
    private fun shown() {
        panel.visibility = View.VISIBLE
        removeCallbacks(hide)
        postDelayed(hide, CONTROLS_MS)
    }

    /** The button shows what a tap does: enter the full screen, or leave it. */
    fun setFullscreen(on: Boolean) = fullscreenButton.setImageResource(if (on) R.drawable.ic_fullscreen_exit else R.drawable.ic_fullscreen)

    /** The video at its own proportions, as large as the view allows. */
    private fun fit(w: Int, h: Int) {
        if (w <= 0 || h <= 0 || width == 0 || height == 0) return
        val scale = minOf(width.toFloat() / w, height.toFloat() / h)
        surface.layoutParams = LayoutParams((w * scale).toInt(), (h * scale).toInt(), Gravity.CENTER)
    }

    /** The controls stay above the system's navigation bar, which is back when the full screen ends. */
    @Suppress("DEPRECATION")
    private fun clearOfSystemBars() {
        val below = rootWindowInsets?.systemWindowInsetBottom ?: 0
        bar.setPadding(context.dp(8), context.dp(4), context.dp(8), context.dp(4) + below)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        if (ready) fit(player.videoWidth, player.videoHeight)
    }

    fun release() {
        if (released) return
        released = true
        removeCallbacks(hide)
        removeCallbacks(tick)
        runCatching { player.release() }
        runCatching { input.close() }
    }

    private companion object { const val CONTROLS_MS = 4000L; const val TICK_MS = 500L
        const val START_MS = 5000; const val READ_AHEAD_MS = 20_000; const val START_GIVE_UP_TICKS = 60 }
}
