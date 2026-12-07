package fr.sentiens.amana

import android.app.Dialog
import android.graphics.Bitmap
import android.view.GestureDetector
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import kotlin.math.abs

/** A picture full screen: swipe for the next, tap for the details. */
class Viewer(private val ctx: MainActivity, private val space: String, private val list: List<Photo>, private var index: Int) {
    private val dialog = Dialog(ctx, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
    private val image = ImageView(ctx).apply { scaleType = ImageView.ScaleType.FIT_CENTER }
    private val name = ctx.text("", 16f, weight = 600).apply { setTextColor(0xFFFFFFFF.toInt()); setSingleLine() }
    private val facts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; visibility = View.GONE }
    private val top = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
    private var token = 0

    fun show() {
        val root = FrameLayout(ctx).apply { setBackgroundColor(0xFF000000.toInt()) }
        root.addView(image, FrameLayout.LayoutParams(-1, -1))
        top.setPadding(ctx.dp(8), ctx.dp(32), ctx.dp(8), ctx.dp(16))
        top.setBackgroundColor(0x88000000.toInt())
        top.addView(ctx.iconButton(R.drawable.ic_close, R.color.accent_on) { dialog.dismiss() }.apply { (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt()) })
        top.addView(name, LinearLayout.LayoutParams(0, -2, 1f))
        top.addView(ctx.iconButton(R.drawable.ic_info) { facts.visibility = if (facts.visibility == View.VISIBLE) View.GONE else View.VISIBLE }
            .apply { (getChildAt(0) as ImageView).setColorFilter(0xFFFFFFFF.toInt()) })
        root.addView(top, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))
        facts.setPadding(ctx.dp(20), ctx.dp(16), ctx.dp(20), ctx.dp(32))
        facts.setBackgroundColor(0xCC000000.toInt())
        root.addView(facts, FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM))

        val gestures = GestureDetector(ctx, object : GestureDetector.SimpleOnGestureListener() {
            override fun onDown(e: MotionEvent) = true
            override fun onSingleTapUp(e: MotionEvent): Boolean {
                top.visibility = if (top.visibility == View.VISIBLE) View.GONE else View.VISIBLE
                if (top.visibility == View.GONE) facts.visibility = View.GONE
                return true
            }
            override fun onFling(a: MotionEvent?, b: MotionEvent, vx: Float, vy: Float): Boolean {
                if (abs(vx) < 800 || abs(vx) < abs(vy)) return false
                go(if (vx < 0) 1 else -1)
                return true
            }
        })
        root.setOnTouchListener { _, e -> gestures.onTouchEvent(e) }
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
        // The thumbnail at once, the picture when it has arrived.
        Thumbs.load(ctx, space, photo.stem, image, null)
        Node.async(ctx, { c ->
            val full = Thumbs.original(ctx, c, space, photo)
            full to Library.meta(ctx, c, space, photo.stem)
        }) { r ->
            if (mine != token) return@async
            r.onSuccess { (bitmap, meta) ->
                if (bitmap != null) { image.tag = null; image.setImageBitmap(bitmap) }
                describe(photo, meta)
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
