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
    private val facts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; visibility = View.GONE }
    private val top = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
    private var token = 0
    private val spinner = ProgressBar(ctx).apply { visibility = View.GONE }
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

    fun show() {
        val root = FrameLayout(ctx).apply { setBackgroundColor(0xFF000000.toInt()) }
        root.addView(image, FrameLayout.LayoutParams(-1, -1))
        top.setPadding(ctx.dp(8), ctx.dp(32), ctx.dp(8), ctx.dp(16))
        top.setBackgroundColor(0x88000000.toInt())
        top.addView(ctx.iconButton(R.drawable.ic_close, R.color.accent_on) { dialog.dismiss() }.apply { (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt()) })
        top.addView(name, LinearLayout.LayoutParams(0, -2, 1f))
        top.addView(ctx.iconButton(R.drawable.ic_info) { facts.visibility = if (facts.visibility == View.VISIBLE) View.GONE else View.VISIBLE }
            .apply { (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt()) })
        root.addView(detail, FrameLayout.LayoutParams(-1, -1))
        root.addView(spinner, FrameLayout.LayoutParams(ctx.dp(40), ctx.dp(40), Gravity.CENTER))
        root.addView(top, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))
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
        dialog.setOnDismissListener { if (ctx.viewer === dialog) ctx.viewer = null }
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
        shown = null
        raw = null
        detailToken++
        detail.visibility = View.GONE
        image.scaleType = ImageView.ScaleType.FIT_CENTER
        Thumbs.load(ctx, space, photo.stem, image, null)
        spinner.visibility = View.VISIBLE
        Node.async(ctx, { c ->
            val full = Thumbs.original(ctx, c, space, photo)
            Triple(full, Library.meta(ctx, c, space, photo.stem), Thumbs.originalFile(ctx, c, space, photo))
        }) { r ->
            if (mine != token) return@async
            spinner.visibility = View.GONE
            r.onSuccess { (bitmap, meta, file) ->
                setRaw(file)
                if (bitmap != null) { image.tag = null; showFull(bitmap) }
                describe(photo, meta)
                // The neighbours' files, so that a swipe finds them there.
                listOf(index + 1, index - 1).mapNotNull { list.getOrNull(it) }.forEach { next ->
                    Node.async(ctx, { c -> Thumbs.originalFile(ctx, c, space, next) }) { }
                }
            }.onFailure { describe(photo, null); ctx.toast(Node.message(it)) }
        }
    }

    private fun describe(photo: Photo, meta: JSONObject?) {
        facts.removeAllViews()
        val rows = listOfNotNull(
            meta?.optString("taken")?.takeIf { it.isNotEmpty() }?.let { ctx.s(R.string.viewer_taken) to it.replace('T', ' ') },
            meta?.takeIf { it.has("width") }?.let { ctx.s(R.string.viewer_size) to "${it.optInt("width")} × ${it.optInt("height")}" },
            meta?.optString("camera")?.takeIf { it.isNotEmpty() }?.let { ctx.s(R.string.viewer_camera) to it },
            meta?.optString("lens")?.takeIf { it.isNotEmpty() }?.let { ctx.s(R.string.viewer_lens) to it },
            listOfNotNull(meta?.optString("focal_length"), meta?.optString("aperture"), meta?.optString("exposure"), meta?.optInt("iso", 0)?.takeIf { it > 0 }?.let { "ISO $it" })
                .filter { it.isNotEmpty() }.takeIf { it.isNotEmpty() }?.let { ctx.s(R.string.viewer_exposure) to it.joinToString(" · ") },
            ctx.s(R.string.viewer_file) to "${photo.path} · ${size(photo.size)}",
        )
        rows.forEach { (k, v) ->
            facts.addView(LinearLayout(ctx).apply {
                setPadding(0, ctx.dp(3), 0, ctx.dp(3))
                addView(TextView(ctx).apply { text = k; textSize = 13f; setTextColor(0xFFCBBFB2.toInt()) }, LinearLayout.LayoutParams(ctx.dp(86), -2))
                addView(TextView(ctx).apply { text = v; textSize = 14f; setTextColor(0xFFFFFFFF.toInt()) }, LinearLayout.LayoutParams(0, -2, 1f))
            })
        }
    }
}
