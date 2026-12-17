package fr.sentiens.amana

import android.app.Dialog
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.media.ExifInterface
import java.io.File
import java.util.concurrent.Executors
import android.graphics.Matrix
import android.graphics.RectF
import android.view.GestureDetector
import android.view.Gravity
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import org.json.JSONObject
import kotlin.math.abs
import kotlin.math.min

/** A picture full screen: swipe for the next, tap for the details. */
class Viewer(private val ctx: MainActivity, private val space: String, private val list: List<Photo>, private var index: Int) {
    private val dialog = Dialog(ctx, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
    private val image = ImageView(ctx).apply { scaleType = ImageView.ScaleType.FIT_CENTER }
    private val name = ctx.text("", 16f, weight = 600).apply { setTextColor(0xFFFFFFFF.toInt()); setSingleLine() }
    private val place = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val facts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; visibility = View.GONE }
    private val top = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
    private var token = 0
    /** A motion photo: the button that plays the video at the end of its file, and the video while it plays. */
    private var motionButton: View? = null
    private var motionVideo: android.widget.VideoView? = null
    private var stream: VideoStream? = null
    /** The video fills the screen: no bar, no system bars, and the phone turned on its side if it is wide. */
    private var fullscreen = false
    /** Left by the button while the phone is still on its side: not entered again until it is upright. */
    private var leftByHand = false
    private val fullscreenButton: ImageView = ImageView(ctx).apply {
        scaleType = ImageView.ScaleType.CENTER_INSIDE
        setPadding(ctx.dp(10), ctx.dp(10), ctx.dp(10), ctx.dp(10))
        background = ctx.shape(0x99000000.toInt(), 24)
        setColorFilter(0xFFFFFFFF.toInt())
        visibility = View.GONE
        setOnClickListener { toggleFullscreen() }
    }

    /** What the screen shows of the system and of the viewer's bar, for a video that fills it or not. */
    @Suppress("DEPRECATION")
    private fun applyFullscreen(on: Boolean) {
        fullscreen = on
        top.visibility = if (on) View.GONE else View.VISIBLE
        if (on) facts.visibility = View.GONE
        fullscreenButton.setImageResource(if (on) R.drawable.ic_fullscreen_exit else R.drawable.ic_fullscreen)
        val window = dialog.window ?: return
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            window.insetsController?.apply {
                systemBarsBehavior = android.view.WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                if (on) hide(android.view.WindowInsets.Type.systemBars()) else show(android.view.WindowInsets.Type.systemBars())
            }
        } else {
            window.decorView.systemUiVisibility = if (on) View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or View.SYSTEM_UI_FLAG_LAYOUT_STABLE else View.SYSTEM_UI_FLAG_VISIBLE
        }
    }

    private fun toggleFullscreen() {
        val landscape = (root?.width ?: 0) > (root?.height ?: 0)
        if (fullscreen) {
            leftByHand = landscape
            applyFullscreen(false)
            ctx.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        } else {
            applyFullscreen(true)
            if (!landscape) ctx.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        }
    }

    /** The phone is turned: a video goes full screen on its side, and back when it is upright again. */
    private fun turned(w: Int, h: Int) {
        if (stream == null) return
        if (w > h) { if (!fullscreen && !leftByHand) applyFullscreen(true) }
        else { leftByHand = false; if (fullscreen) { applyFullscreen(false); ctx.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED } }
    }
    private var root: FrameLayout? = null
    private val spinner = ProgressBar(ctx).apply { visibility = View.GONE }
    /** The spinner is shown once the picture has been awaited for a second, not before. */
    private val showSpinner = Runnable { spinner.visibility = View.VISIBLE }
    private fun waiting(on: Boolean) {
        spinner.removeCallbacks(showSpinner)
        spinner.visibility = View.GONE
        if (on) spinner.postDelayed(showSpinner, SPINNER_DELAY_MS)
    }
    /** The part of the original that is on screen, decoded at its own resolution while zoomed. */
    private val detail = ImageView(ctx).apply { scaleType = ImageView.ScaleType.MATRIX; visibility = View.GONE }

    // The original, for the detail: its file, its size as stored and how it is turned to be upright.
    private var raw: File? = null
    private var rawW = 0
    private var rawH = 0
    private var turn = 0
    private val worker = Executors.newSingleThreadExecutor()
    // Touched by the worker only.
    private var decoder: BitmapRegionDecoder? = null
    private var decoderFile: File? = null
    private var detailToken = 0
    private val handler = Handler(Looper.getMainLooper())
    private val refine = Runnable { refineNow() }

    /** Size of the picture once upright. */
    private val uprightW get() = if (turn == 90 || turn == 270) rawH else rawW
    private val uprightH get() = if (turn == 90 || turn == 270) rawW else rawH

    /** The picture moved or zoomed: the detail is out of date; a new one is made when it rests. */
    private fun moved() {
        detailToken++
        detail.visibility = View.GONE
        handler.removeCallbacks(refine)
        val b = shown ?: return
        // Only if the original has more pixels than what is shown.
        if (zoomed() && uprightW > b.width) handler.postDelayed(refine, 150)
    }

    private fun refineNow() {
        val b = shown ?: return
        val file = raw ?: return
        val inverse = Matrix()
        if (!m.invert(inverse)) return
        // What is on screen, in the pixels of the picture shown, then of the upright original.
        val visible = RectF(0f, 0f, image.width.toFloat(), image.height.toFloat()).also { inverse.mapRect(it) }
        if (!visible.intersect(0f, 0f, b.width.toFloat(), b.height.toFloat())) return
        val screen = RectF(visible).also { m.mapRect(it) }
        val f = uprightW.toFloat() / b.width
        val up = RectF(visible.left * f, visible.top * f, visible.right * f, visible.bottom * f)
        val w = uprightW.toFloat(); val h = uprightH.toFloat()
        // ... and in the pixels as stored, which is what is decoded.
        val src = when (turn) {
            90 -> RectF(up.top, w - up.right, up.bottom, w - up.left)
            270 -> RectF(h - up.bottom, up.left, h - up.top, up.right)
            180 -> RectF(w - up.right, h - up.bottom, w - up.left, h - up.top)
            else -> up
        }
        val area = Rect(src.left.toInt().coerceIn(0, rawW), src.top.toInt().coerceIn(0, rawH), src.right.toInt().coerceIn(0, rawW), src.bottom.toInt().coerceIn(0, rawH))
        if (area.width() < 8 || area.height() < 8) return
        // As many pixels as the screen can show of it, no more.
        var sample = 1
        while (up.width() / (sample * 2) >= screen.width() && up.height() / (sample * 2) >= screen.height()) sample *= 2
        val mine = detailToken
        worker.execute {
            if (mine != detailToken) return@execute
            val part = try {
                if (decoderFile != file) {
                    decoder?.recycle()
                    @Suppress("DEPRECATION") run { decoder = BitmapRegionDecoder.newInstance(file.path, false) }
                    decoderFile = file
                }
                decoder?.decodeRegion(area, BitmapFactory.Options().apply { inSampleSize = sample })
            } catch (_: Throwable) { null } ?: return@execute
            val upright = if (turn == 0) part else Bitmap.createBitmap(part, 0, 0, part.width, part.height, Matrix().apply { postRotate(turn.toFloat()) }, true)
            handler.post {
                if (mine != detailToken) return@post
                detail.setImageBitmap(upright)
                detail.imageMatrix = Matrix().apply { setRectToRect(RectF(0f, 0f, upright.width.toFloat(), upright.height.toFloat()), screen, Matrix.ScaleToFit.FILL) }
                detail.visibility = View.VISIBLE
            }
        }
    }

    /** Where the original is, and how big and how turned: what the detail needs. */
    private fun setRaw(file: File?) {
        raw = file
        if (file == null) return
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        rawW = bounds.outWidth; rawH = bounds.outHeight
        turn = when (runCatching { ExifInterface(file.path).getAttributeInt(ExifInterface.TAG_ORIENTATION, 1) }.getOrDefault(1)) {
            3 -> 180; 6 -> 90; 8 -> 270; else -> 0
        }
    }

    // Zoom and pan of the full picture: the matrix maps the bitmap to the screen.
    private val m = Matrix()
    private var shown: Bitmap? = null
    private var fit = 1f

    private fun scale(): Float = FloatArray(9).also { m.getValues(it) }[Matrix.MSCALE_X]
    private fun zoomed() = shown != null && scale() > fit * 1.02f

    private fun showFull(b: Bitmap) {
        shown = b
        fit = min(image.width.toFloat() / b.width, image.height.toFloat() / b.height)
        m.reset()
        m.postScale(fit, fit)
        m.postTranslate((image.width - b.width * fit) / 2, (image.height - b.height * fit) / 2)
        image.scaleType = ImageView.ScaleType.MATRIX
        image.setImageBitmap(b)
        image.imageMatrix = m
        moved()
    }

    /** Keeps the picture from being dragged off the screen (centred when it is smaller than it). */
    private fun settle() {
        val b = shown ?: return
        val r = RectF(0f, 0f, b.width.toFloat(), b.height.toFloat()).also { m.mapRect(it) }
        val w = image.width.toFloat(); val h = image.height.toFloat()
        val dx = if (r.width() <= w) (w - r.width()) / 2 - r.left else if (r.left > 0) -r.left else if (r.right < w) w - r.right else 0f
        val dy = if (r.height() <= h) (h - r.height()) / 2 - r.top else if (r.top > 0) -r.top else if (r.bottom < h) h - r.bottom else 0f
        m.postTranslate(dx, dy)
        image.imageMatrix = m
        moved()
    }

    private fun zoomBy(factor: Float, x: Float, y: Float) {
        if (shown == null) return
        val now = scale()
        val to = (now * factor).coerceIn(fit, fit * 8)
        m.postScale(to / now, to / now, x, y)
        settle()
    }

    /** Stops the video of a motion photo and shows the picture again. */
    private fun stopMotion() {
        motionVideo?.let { v -> runCatching { v.stopPlayback() }; root?.removeView(v) }
        motionVideo = null
        stream?.let { it.release(); root?.removeView(it) }
        stream = null
        fullscreenButton.visibility = View.GONE
        if (fullscreen) applyFullscreen(false)
        leftByHand = false
        ctx.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        image.visibility = View.VISIBLE
    }

    /**
     * A video of the space, over its thumbnail, read by chunks as it plays (no wait for the whole
     * file), with the player's controls. If the phone cannot play it, the system's players are asked.
     */
    private fun playVideo(photo: Photo) {
        stopMotion()
        val mine = token
        Node.async(ctx, { c -> SpaceSource(c, space, photo.path) }) { r ->
            if (mine != token) { r.getOrNull()?.close(); return@async }
            r.onFailure { openWithSystem(ctx, space, photo.path) }
            r.onSuccess { source ->
                val view = VideoStream(ctx, source, { shown -> fullscreenButton.visibility = if (shown) View.VISIBLE else View.GONE }) { stopMotion(); openWithSystem(ctx, space, photo.path) }
                stream = view
                fullscreenButton.setImageResource(R.drawable.ic_fullscreen)
                fullscreenButton.visibility = View.VISIBLE
                // On its side the phone starts the video full screen.
                if ((root?.width ?: 0) > (root?.height ?: 0)) applyFullscreen(true)
                root?.addView(view, 2, FrameLayout.LayoutParams(-1, -1, Gravity.CENTER))
                detail.visibility = View.GONE
            }
        }
    }

    /** The video of the motion photo `file`, over the picture: it loops, and a tap brings the picture back. */
    private fun playMotion(file: File, start: Long) {
        val mine = token
        Node.async(ctx, { MotionPhoto.extract(ctx, file, start) }) { r ->
            if (mine != token) return@async
            r.onFailure { ctx.toast(ctx.s(R.string.preview_failed)) }
            r.onSuccess { video ->
                stopMotion()
                val view = android.widget.VideoView(ctx)
                view.setVideoPath(video.path)
                view.setOnPreparedListener { it.isLooping = true; view.start() }
                view.setOnErrorListener { _, _, _ -> stopMotion(); ctx.toast(ctx.s(R.string.preview_failed)); true }
                view.setOnClickListener { stopMotion() }
                motionVideo = view
                // Under the bar and the details, over the picture and its detail.
                root?.addView(view, 2, FrameLayout.LayoutParams(-1, -1, Gravity.CENTER))
                detail.visibility = View.GONE
            }
        }
    }

    fun show() {
        val root = FrameLayout(ctx).apply { setBackgroundColor(0xFF000000.toInt()) }
        this.root = root
        root.addView(image, FrameLayout.LayoutParams(-1, -1))
        top.setPadding(ctx.dp(8), ctx.dp(32), ctx.dp(8), ctx.dp(16))
        top.setBackgroundColor(0x88000000.toInt())
        top.addView(ctx.iconButton(R.drawable.ic_close, R.color.accent_on) { dialog.dismiss() }.apply { (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt()) })
        top.addView(name, LinearLayout.LayoutParams(0, -2, 1f))
        // The motion of a motion photo plays from this button, next to share; it is there for those photos only.
        motionButton = ctx.iconButton(R.drawable.ic_play) { }.apply {
            visibility = View.GONE
            contentDescription = ctx.s(R.string.preview_motion)
            (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt())
        }
        top.addView(motionButton)
        top.addView(ctx.iconButton(R.drawable.ic_share) { shareWithSystem(ctx, space, list[index].path) }
            .apply { (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt()) })
        top.addView(ctx.iconButton(R.drawable.ic_info) { facts.visibility = if (facts.visibility == View.VISIBLE) View.GONE else View.VISIBLE }
            .apply { (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt()) })
        root.addView(detail, FrameLayout.LayoutParams(-1, -1))
        root.addView(spinner, FrameLayout.LayoutParams(ctx.dp(40), ctx.dp(40), Gravity.CENTER))
        root.addView(top, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))
        root.addView(fullscreenButton, FrameLayout.LayoutParams(ctx.dp(48), ctx.dp(48), Gravity.END or Gravity.BOTTOM).apply { rightMargin = ctx.dp(16); bottomMargin = ctx.dp(110) })
        root.addOnLayoutChangeListener { _, l, t, r, b, ol, ot, or2, ob -> if (r - l != or2 - ol || b - t != ob - ot) turned(r - l, b - t) }
        facts.setPadding(ctx.dp(20), ctx.dp(16), ctx.dp(20), ctx.dp(32))
        facts.setBackgroundColor(0xCC000000.toInt())
        root.addView(facts, FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM))

        val pinch = ScaleGestureDetector(ctx, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
            override fun onScale(d: ScaleGestureDetector): Boolean { zoomBy(d.scaleFactor, d.focusX, d.focusY); return true }
        })
        val gestures = GestureDetector(ctx, object : GestureDetector.SimpleOnGestureListener() {
            override fun onDown(e: MotionEvent) = true
            override fun onSingleTapConfirmed(e: MotionEvent): Boolean {
                top.visibility = if (top.visibility == View.VISIBLE) View.GONE else View.VISIBLE
                if (top.visibility == View.GONE) facts.visibility = View.GONE
                return true
            }
            override fun onDoubleTap(e: MotionEvent): Boolean {
                if (zoomed()) { showFull(shown ?: return true) } else zoomBy(3f, e.x, e.y)
                return true
            }
            override fun onScroll(a: MotionEvent?, b: MotionEvent, dx: Float, dy: Float): Boolean {
                if (!zoomed() || pinch.isInProgress) return false
                m.postTranslate(-dx, -dy); settle(); return true
            }
            override fun onFling(a: MotionEvent?, b: MotionEvent, vx: Float, vy: Float): Boolean {
                if (zoomed() || pinch.isInProgress || abs(vx) < 800 || abs(vx) < abs(vy)) return false
                go(if (vx < 0) 1 else -1)
                return true
            }
        })
        root.setOnTouchListener { _, e -> pinch.onTouchEvent(e); gestures.onTouchEvent(e) }
        dialog.setContentView(root)
        ctx.viewer = dialog
        dialog.setOnKeyListener { _, key, e ->
            // Back leaves the full screen first.
            if (key == android.view.KeyEvent.KEYCODE_BACK && e.action == android.view.KeyEvent.ACTION_UP && fullscreen) { toggleFullscreen(); true } else false
        }
        dialog.setOnDismissListener { stopMotion(); if (ctx.viewer === dialog) ctx.viewer = null }
        dialog.show()
        open()
    }

    private fun go(by: Int) {
        val next = index + by
        if (next in list.indices) { index = next; open() }
    }

    private fun open() {
        val photo = list[index]
        val mine = ++token
        name.text = "${index + 1} / ${list.size}  ·  ${photo.name}"
        facts.removeAllViews()
        // The thumbnail at once, the picture when it has arrived (with a wheel meanwhile: the
        // thumbnail is small, it is not the picture).
        stopMotion()
        motionButton?.visibility = View.GONE
        shown = null
        raw = null
        detailToken++
        detail.visibility = View.GONE
        image.scaleType = ImageView.ScaleType.FIT_CENTER
        Thumbs.load(ctx, space, photo.stem, image, null)
        waiting(true)
        Node.async(ctx, { c ->
            // A video is not downloaded nor decoded as a picture: the player reads it by chunks.
            val file = if (photo.video) null else Thumbs.originalFile(ctx, c, space, photo)
            val full = if (photo.video) null else Thumbs.original(ctx, c, space, photo)
            Pair(Triple(full, Library.meta(ctx, c, space, photo.stem), file), file?.let { MotionPhoto.videoStart(it) } ?: -1L)
        }) { r ->
            if (mine != token) return@async
            waiting(false)
            r.onSuccess { (loaded, motion) ->
                val (bitmap, meta, file) = loaded
                setRaw(file)
                // A motion photo: its video is in the file, a tap away.
                // A video plays at once, with its controls; the button plays it again.
                if (photo.video) {
                    motionButton?.apply { visibility = View.VISIBLE; setOnClickListener { playVideo(photo) } }
                    playVideo(photo)
                }
                if (file != null && motion >= 0) motionButton?.apply { visibility = View.VISIBLE; setOnClickListener { playMotion(file, motion) } }
                if (bitmap != null) { image.tag = null; showFull(bitmap) }
                describe(photo, meta)
                showPlace(photo, meta)
                // The neighbours' files, so that a swipe finds them there.
                listOf(index + 1, index - 1).mapNotNull { list.getOrNull(it) }.filter { !it.video }.forEach { next ->
                    Node.async(ctx, { c -> Thumbs.originalFile(ctx, c, space, next) }) { }
                }
            }.onFailure { describe(photo, null); ctx.toast(Node.message(it)) }
        }
    }

    /** The place, under the date: its name, and a small map (tiles, see [PlacesMap]) when the picture has a position. */
    private fun showPlace(photo: Photo, meta: JSONObject?) {
        val gps = meta?.optJSONArray("gps")
        val spot = if (gps != null && gps.length() == 2) Spot(photo.stem, gps.optDouble(0), gps.optDouble(1)) else null
        Node.async(ctx, { c -> Library.placeName(c, space, photo.stem) }) { r ->
            if (photo !== list.getOrNull(index)) return@async
            val label = r.getOrNull()
            if (label == null && spot == null) return@async
            place.removeAllViews()
            if (label != null) place.addView(TextView(ctx).apply {
                text = label; textSize = 14f; setTextColor(0xFFFFFFFF.toInt()); setPadding(0, ctx.dp(2), 0, ctx.dp(2))
            })
            if (spot != null) place.addView(PlacesMap(ctx, space, listOf(spot), 14.0) { }, LinearLayout.LayoutParams(-1, ctx.dp(120)).apply { topMargin = ctx.dp(6); bottomMargin = ctx.dp(6) })
        }
    }

    /**
     * What is known of the picture, in a few lines instead of a table: when it was taken, with what,
     * how it was set, how big it is.
     */
    private fun describe(photo: Photo, meta: JSONObject?) {
        facts.removeAllViews()
        fun text(value: String, sp: Float, color: Int, bold: Boolean = false) = TextView(ctx).apply {
            this.text = value; textSize = sp; setTextColor(color)
            if (bold) typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL)
            setPadding(0, ctx.dp(2), 0, ctx.dp(2))
        }
        val white = 0xFFFFFFFF.toInt(); val soft = 0xFFCBBFB2.toInt()
        fun string(key: String) = meta?.optString(key)?.takeIf { it.isNotEmpty() }

        // When: "12 May 2026, 10:30", in the language of the phone.
        val taken = string("taken")?.let { raw ->
            runCatching {
                val parsed = java.text.SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss", java.util.Locale.US).parse(raw)
                java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.LONG, java.text.DateFormat.SHORT).format(parsed!!)
            }.getOrDefault(raw.replace('T', ' '))
        }
        if (taken != null) facts.addView(text(taken, 16f, white, bold = true))
        // Where: the place's name and a small map, filled in when the node has answered (see `open`).
        place.removeAllViews()
        facts.addView(place)
        // With what and how: one small, muted line, since it is what one looks at least.
        val camera = string("camera")
        val lens = string("lens")?.takeIf { camera == null || !it.contains(camera, ignoreCase = true) }
        // The node gives the numbers as the camera wrote them ("1/433.65 s", "1.85", "6.81"): said as one reads them.
        fun number(v: String?) = v?.removeSuffix("mm")?.removePrefix("f/")?.trim()?.toDoubleOrNull()
        val aperture = number(string("aperture"))?.let { "f/" + "%.1f".format(java.util.Locale.US, it).removeSuffix(".0") }
        val exposure = string("exposure")?.let { raw ->
            val t = raw.removeSuffix("s").trim()
            if (t.startsWith("1/")) t.drop(2).toDoubleOrNull()?.let { "1/${Math.round(it)} s" } ?: raw
            else t.toDoubleOrNull()?.let { if (it >= 1) "%.1f s".format(java.util.Locale.US, it).removeSuffix(".0 s") + " s" else "1/${Math.round(1 / it)} s" } ?: raw
        }
        val focal = number(string("focal_length"))?.let { "%.1f mm".format(java.util.Locale.US, it).replace(".0 mm", " mm") }
        // The lens often says what follows ("back camera 6.81mm f/1.85"): not said twice.
        val said = listOfNotNull(number(string("aperture")), number(string("focal_length"))).map { "%.2f".format(java.util.Locale.US, it).trimEnd('0').trimEnd('.') }
        val lensName = lens?.takeIf { l -> said.none { l.contains(it) } }
        listOfNotNull(camera, lensName, aperture, exposure, meta?.optInt("iso", 0)?.takeIf { it > 0 }?.let { "ISO $it" }, focal)
            .takeIf { it.isNotEmpty() }?.let { facts.addView(text(it.joinToString(" · "), 12f, soft)) }
        // How big: pixels (and megapixels), duration for a video, the size of the file.
        val width = meta?.optInt("width", 0) ?: 0
        val height = meta?.optInt("height", 0) ?: 0
        val seconds = meta?.optInt("duration", 0) ?: 0
        listOfNotNull(
            if (width > 0 && height > 0) "$width × $height" else null,
            if (width > 0 && height > 0 && width.toLong() * height >= 500_000) "%.1f MP".format(width.toLong() * height / 1e6) else null,
            if (seconds > 0) "%d:%02d".format(seconds / 60, seconds % 60) else null,
            size(photo.size),
        ).let { facts.addView(text(it.joinToString(" · "), 13f, soft)) }
        facts.addView(text(photo.path, 12f, soft))
    }
}
