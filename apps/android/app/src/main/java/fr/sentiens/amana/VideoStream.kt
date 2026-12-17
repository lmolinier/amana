package fr.sentiens.amana

import android.content.Context
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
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

    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
        if (position >= this.size) return -1
        val got = c.readRange(space, path, position.toULong(), minOf(size, MAX_READ).toUInt())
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
        visibility = View.GONE
        addView(playButton, LinearLayout.LayoutParams(ctx.dp(44), ctx.dp(44)))
        addView(position)
        addView(seek, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ctx.dp(4); marginEnd = ctx.dp(4) })
        addView(length)
        addView(fullscreenButton, LinearLayout.LayoutParams(ctx.dp(44), ctx.dp(44)))
    }
    private val hide: Runnable = Runnable { if (player.isPlayingSafe()) bar.visibility = View.GONE }
    private val tick = object : Runnable {
        override fun run() {
            if (released) return
            clearOfSystemBars()
            if (ready && !dragging) { seek.progress = player.currentPosition; position.text = clockText(player.currentPosition) }
            playButton.setImageResource(if (ready && player.isPlaying) R.drawable.ic_pause else R.drawable.ic_play)
            postDelayed(this, TICK_MS)
        }
    }

    init {
        addView(surface, LayoutParams(-1, -1, Gravity.CENTER))
        addView(bar, LayoutParams(-1, -2, Gravity.BOTTOM))
        when (input) {
            is VideoInput.Local -> player.setDataSource(input.file.path)
            is VideoInput.Remote -> player.setDataSource(input.source)
        }
        player.setOnPreparedListener {
            ready = true
            seek.max = it.duration
            length.text = clockText(it.duration)
            fit(it.videoWidth, it.videoHeight)
            it.start()
            shown()
        }
        player.setOnVideoSizeChangedListener { _, w, h -> fit(w, h) }
        player.setOnCompletionListener { bar.visibility = View.VISIBLE; removeCallbacks(hide) }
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
            if (bar.visibility == View.VISIBLE) { removeCallbacks(hide); bar.visibility = View.GONE } else shown()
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

    private fun toggle() {
        if (!ready) return
        if (player.isPlaying) player.pause() else player.start()
    }

    /** The controls are shown, and hidden again after a few seconds of playing. */
    private fun shown() {
        bar.visibility = View.VISIBLE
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

    private companion object { const val CONTROLS_MS = 4000L; const val TICK_MS = 500L }
}
