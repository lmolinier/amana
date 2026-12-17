package fr.sentiens.amana

import android.content.Context
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.widget.FrameLayout
import android.widget.MediaController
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

/** A video of a space, played as it arrives, with the player's controls (play, pause, jump). */
class VideoStream(ctx: Context, private val source: SpaceSource, private val onControls: (Boolean) -> Unit, private val onFailure: () -> Unit) : FrameLayout(ctx) {
    private val surface = SurfaceView(ctx)
    private val player = MediaPlayer()
    private var ready = false
    private var released = false
    private val controller = MediaController(ctx)
    private val hideControls = Runnable { onControls(false) }

    init {
        addView(surface, LayoutParams(-1, -1, Gravity.CENTER))
        player.setDataSource(source)
        player.setOnPreparedListener {
            ready = true
            fit(it.videoWidth, it.videoHeight)
            it.start()
        }
        player.setOnVideoSizeChangedListener { _, w, h -> fit(w, h) }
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
        controller.setMediaPlayer(object : MediaController.MediaPlayerControl {
            override fun start() = player.start()
            override fun pause() = player.pause()
            override fun getDuration() = if (ready) player.duration else 0
            override fun getCurrentPosition() = if (ready) player.currentPosition else 0
            override fun seekTo(pos: Int) = player.seekTo(pos)
            override fun isPlaying() = ready && player.isPlaying
            override fun getBufferPercentage() = 100
            override fun canPause() = true
            override fun canSeekBackward() = true
            override fun canSeekForward() = true
            override fun getAudioSessionId() = player.audioSessionId
        })
        controller.setAnchorView(this)
        setOnClickListener {
            if (!ready) return@setOnClickListener
            if (controller.isShowing) { controller.hide(); onControls(false) } else { controller.show(CONTROLS_MS); onControls(true); removeCallbacks(hideControls); postDelayed(hideControls, CONTROLS_MS.toLong()) }
        }
    }

    /** The video at its own proportions, as large as the view allows. */
    private fun fit(w: Int, h: Int) {
        if (w <= 0 || h <= 0 || width == 0 || height == 0) return
        val scale = minOf(width.toFloat() / w, height.toFloat() / h)
        surface.layoutParams = LayoutParams((w * scale).toInt(), (h * scale).toInt(), Gravity.CENTER)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        if (ready) fit(player.videoWidth, player.videoHeight)
    }

    fun release() {
        if (released) return
        released = true
        removeCallbacks(hideControls)
        runCatching { controller.hide() }
        runCatching { player.release() }
        runCatching { source.close() }
    }

    private companion object { const val CONTROLS_MS = 4000 }
}
