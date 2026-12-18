package fr.sentiens.amana.gallery

import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.content.Context
import android.view.MotionEvent
import android.view.View
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView

/** What the gallery's grid shows, one cell after the other: a month's heading, a picture, an album. */
sealed interface GalleryItem {
    data class Month(val label: String, val count: Int, val hashes: List<String>) : GalleryItem
    data class Pic(val photo: Photo, val index: Int) : GalleryItem
    data class Alb(val album: Album) : GalleryItem
}

/**
 * A handle at the right edge that follows the scroll and can be dragged to jump through the
 * years: a bubble tells the month it is at.
 */
class Scrubber(
    private val ctx: Context,
    private val grid: RecyclerView,
    private val layout: GridLayoutManager,
    private val itemsOf: () -> List<GalleryItem>,
    private val columnsOf: () -> Int,
    private val monthAt: (Int) -> String?,
) : View(ctx) {
    private val items get() = itemsOf()
    private val columns get() = columnsOf()

    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = ctx.dp(14).toFloat(); color = ctx.col(R.color.accent_on); typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL) }
    private val yearText = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = ctx.dp(12).toFloat(); typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL); textAlign = Paint.Align.RIGHT }
    private var dragging = false
    private var dragY = 0f
    /** Scrolling just happened: the years and the month are shown for a moment. */
    private var active = false
    private val fade = Runnable { active = false; invalidate() }
    private val strip = ctx.dp(44)
    private val handleH = ctx.dp(56).toFloat()
    private val pad = ctx.dp(6).toFloat()
    /** Where each year starts, as a share of the scroll, worked out from the rows of each month. */
    private var years: List<Pair<String, Float>> = emptyList()
    private var yearsFor: List<GalleryItem>? = null

    init {
        grid.addOnScrollListener(object : RecyclerView.OnScrollListener() {
            override fun onScrolled(r: RecyclerView, dx: Int, dy: Int) {
                if (dragging) return
                active = true; removeCallbacks(fade); postDelayed(fade, 1300); invalidate()
            }
        })
    }

    // The height of everything, worked out from the rows of each month: the grid's own estimate
    // of it is rough, and the handle must stand where the month really is.
    private var model: List<GalleryItem>? = null
    private var monthPos = IntArray(0)
    private var monthY = FloatArray(0)
    private var total = 1f
    private var cell = 1f
    private val head get() = ctx.dp(52).toFloat()

    private fun build() {
        val cellNow = (grid.width - grid.paddingLeft - grid.paddingRight) / columns.toFloat()
        if (model === items && cellNow == cell) return
        model = items; cell = cellNow
        val pos = mutableListOf<Int>(); val ys = mutableListOf<Float>()
        var y = 0f
        items.forEachIndexed { i, item ->
            if (item is GalleryItem.Month) {
                pos += i; ys += y
                y += head + kotlin.math.ceil(item.count / columns.toDouble()).toFloat() * cell
            }
        }
        monthPos = pos.toIntArray(); monthY = ys.toFloatArray(); total = y + grid.paddingBottom
    }

    private fun range() = (total - grid.height).coerceAtLeast(1f)

    /** How far the first row on screen is from the top of everything. */
    private fun offset(): Float {
        build()
        val p = layout.findFirstVisibleItemPosition().coerceAtLeast(0)
        val m = monthPos.indexOfLast { it <= p }.coerceAtLeast(0)
        if (monthPos.isEmpty()) return 0f
        val inside = if (p == monthPos[m]) 0f else head + ((p - monthPos[m] - 1) / columns) * cell
        val top = layout.findViewByPosition(p)?.top ?: 0
        return monthY[m] + inside - top
    }

    private fun fraction() = (offset() / range()).coerceIn(0f, 1f)
    private fun travel() = height - handleH - 2 * pad

    private fun markYears() {
        build()
        if (yearsFor === items) return
        yearsFor = items
        var last = ""
        val out = mutableListOf<Pair<String, Float>>()
        monthPos.forEachIndexed { k, i ->
            val year = (items[i] as GalleryItem.Month).label.takeLast(4)
            if (year != last) { out += year to (monthY[k] / range()).coerceIn(0f, 1f); last = year }
        }
        years = out
    }

    override fun onTouchEvent(e: MotionEvent): Boolean {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                if (e.x < width - strip) return false
                snapped = -1; dragging = true; parent.requestDisallowInterceptTouchEvent(true)
                jump(e.y)
            }
            MotionEvent.ACTION_MOVE -> if (dragging) jump(e.y)
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> { dragging = false; active = true; removeCallbacks(fade); postDelayed(fade, 1300); invalidate() }
        }
        return dragging
    }

    /** The month the finger is on while dragging: the grid goes to its start, and the handle sits on it. */
    private var snapped = -1

    private fun jump(y: Float) {
        dragY = y
        build()
        if (monthPos.isEmpty()) return
        val f = ((y - pad - handleH / 2) / travel()).coerceIn(0f, 1f)
        val at = f * range()
        val m = monthY.indexOfLast { it <= at }.coerceAtLeast(0)
        if (m != snapped) {
            snapped = m
            performHapticFeedback(android.view.HapticFeedbackConstants.CLOCK_TICK)
            grid.stopScroll()
            layout.scrollToPositionWithOffset(monthPos[m], 0)
        }
        invalidate()
    }

    private fun pill(c: Canvas, label: String, right: Float, mid: Float) {
        val w = text.measureText(label) + ctx.dp(28)
        val h = ctx.dp(40).toFloat()
        paint.color = ctx.col(R.color.accent); paint.alpha = 255
        c.drawRoundRect(RectF(right - w, mid - h / 2, right, mid + h / 2), h / 2, h / 2, paint)
        c.drawText(label, right - w + ctx.dp(14), mid + text.textSize / 3, text)
    }

    override fun onDraw(c: Canvas) {
        build()
        if (range() < ctx.dp(200)) return
        // Dragging: the handle sits on the month the grid went to; else it follows the scroll.
        val f = if (dragging && snapped >= 0) (monthY[snapped] / range()).coerceIn(0f, 1f) else fraction()
        val top = pad + f * travel()
        val x = width - ctx.dp(12).toFloat()
        val showing = dragging || active
        if (dragging) {
            // The rail: a month is a dot, a year a label; the finger picks among them.
            paint.color = ctx.col(R.color.panel); paint.alpha = 215
            c.drawRoundRect(RectF(width - strip.toFloat(), pad, width.toFloat() - ctx.dp(2), height - pad), ctx.dp(18).toFloat(), ctx.dp(18).toFloat(), paint)
            paint.color = ctx.col(R.color.muted); paint.alpha = 150
            var lastDot = -1000f
            monthY.forEach { my ->
                val y = pad + (my / range()).coerceIn(0f, 1f) * travel() + handleH / 2
                if (y - lastDot >= ctx.dp(7)) { c.drawCircle(x, y, ctx.dp(1.5f).toFloat(), paint); lastDot = y }
            }
        }
        if (showing) {
            markYears()
            yearText.color = ctx.col(if (dragging) R.color.text else R.color.muted)
            var lastY = -1000f
            years.forEach { (year, share) ->
                val y = pad + share * travel() + handleH / 2
                if (y - lastY < ctx.dp(26)) return@forEach
                lastY = y
                if (!dragging) {
                    val w = yearText.measureText(year)
                    paint.color = ctx.col(R.color.panel); paint.alpha = 225
                    c.drawRoundRect(RectF(x - ctx.dp(16) - w - ctx.dp(6), y - ctx.dp(11), x - ctx.dp(4), y + ctx.dp(11)), ctx.dp(11).toFloat(), ctx.dp(11).toFloat(), paint)
                }
                c.drawText(year, x - ctx.dp(10), y + yearText.textSize / 3, yearText)
            }
        }
        paint.color = ctx.col(if (dragging) R.color.accent else R.color.muted)
        paint.alpha = if (dragging) 255 else 140
        c.drawRoundRect(RectF(x - ctx.dp(3), top, x + ctx.dp(3), top + handleH), ctx.dp(3).toFloat(), ctx.dp(3).toFloat(), paint)
        if (showing) {
            val label = if (dragging && snapped >= 0) (items[monthPos[snapped]] as GalleryItem.Month).label
                else monthAt(layout.findFirstVisibleItemPosition()) ?: return
            if (dragging) pill(c, label, width - strip.toFloat() - ctx.dp(8), top + handleH / 2)
            else pill(c, label, width - ctx.dp(16).toFloat(), ctx.dp(34).toFloat())
        }
    }
}
