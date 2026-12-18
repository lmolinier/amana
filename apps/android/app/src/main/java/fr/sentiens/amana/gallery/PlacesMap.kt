package fr.sentiens.amana.gallery

import fr.sentiens.amana.core.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.drawable.Drawable
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.widget.ImageView
import androidx.core.graphics.ColorUtils
import android.graphics.Rect
import android.graphics.RectF
import kotlin.math.PI
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.tan
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/** Where a picture was taken: the hash of its content, and its position in degrees. */
data class Spot(val stem: String, val lat: Double, val lon: Double)

/**
 * The world as the places screen draws it: land and borders from Natural Earth (public domain,
 * 1:50m), a 150 KB file in the app, so no tile is ever downloaded and nobody learns where the
 * pictures were taken. See `scripts/make-land.py` for how it is made.
 */
object WorldMap {
    /** A coastline (`border` false: the ring of a piece of land) or a border, as (longitude, latitude) pairs. */
    class Line(val border: Boolean, val xy: FloatArray, val minX: Float, val minY: Float, val maxX: Float, val maxY: Float)

    @Volatile private var lines: List<Line>? = null
    private var loading = false

    /** The map, once it is read (a few tens of milliseconds, on another thread); `ready` is called on the main thread. */
    fun get(ctx: Context, ready: () -> Unit): List<Line>? {
        lines?.let { return it }
        val app = ctx.applicationContext
        synchronized(this) { if (loading) return null; loading = true }
        Background.io.execute {
            try {
                lines = runCatching { read(app.resources.openRawResource(R.raw.land).use { it.readBytes() }) }.getOrDefault(emptyList())
            } finally {
                loading = false
                Background.main.post(ready)
            }
        }
        return null
    }

    private fun read(b: ByteArray): List<Line> {
        var at = 5
        require(String(b, 0, 5) == "AMLD1")
        fun varint(): Long {
            var v = 0L; var shift = 0
            while (true) { val x = b[at++].toInt() and 0xFF; v = v or ((x and 0x7F).toLong() shl shift); if (x < 0x80) return v; shift += 7 }
        }
        fun unzig(n: Long) = (n ushr 1) xor -(n and 1)
        val count = ((b[at].toInt() and 0xFF) shl 24) or ((b[at + 1].toInt() and 0xFF) shl 16) or ((b[at + 2].toInt() and 0xFF) shl 8) or (b[at + 3].toInt() and 0xFF)
        at += 4
        val out = ArrayList<Line>(count)
        repeat(count) {
            val border = b[at++].toInt() == 1
            val n = varint().toInt()
            val xy = FloatArray(n * 2)
            var x = 0L; var y = 0L
            var minX = Float.MAX_VALUE; var minY = Float.MAX_VALUE; var maxX = -Float.MAX_VALUE; var maxY = -Float.MAX_VALUE
            for (i in 0 until n) {
                x += unzig(varint()); y += unzig(varint())
                val fx = x / 1000f; val fy = y / 1000f
                xy[2 * i] = fx; xy[2 * i + 1] = fy
                minX = min(minX, fx); maxX = max(maxX, fx); minY = min(minY, fy); maxY = max(maxY, fy)
            }
            out += Line(border, xy, minX, minY, maxX, maxY)
        }
        return out
    }
}

/**
 * The places the pictures were taken, on a map: OpenStreetMap tiles (see [OsmTiles]) over the
 * world drawn from the file in the app, which shows at once and when there is no network. Each
 * group of nearby pictures is a round thumbnail of one of them with their number, and the groups
 * split as one zooms in. Pinch and drag to move around, double-tap to zoom, tap a group to open
 * its pictures.
 */
class PlacesMap(ctx: Context, private val space: String, private val spots: List<Spot>, private val maxZoom: Double = MAX_ZOOM, private val onOpen: (List<Spot>) -> Unit) : View(ctx) {
    private class Group(var x: Float, var y: Float, val spots: MutableList<Spot>) { lateinit var shown: Spot }

    /** Holds the thumbnail of one picture, loaded like the grid's, and tells the map when it arrives. */
    private inner class Face(ctx: Context) : ImageView(ctx) {
        override fun setImageBitmap(bm: android.graphics.Bitmap?) { super.setImageBitmap(bm); this@PlacesMap.invalidate() }
        override fun setImageDrawable(d: Drawable?) { super.setImageDrawable(d); this@PlacesMap.invalidate() }
    }

    // The map is the one of the tiles (Web Mercator): a position is (x, y) from 0 to 1 over the world.
    private val wx = DoubleArray(spots.size) { (spots[it].lon + 180) / 360 }
    private val wy = DoubleArray(spots.size) { mercatorY(spots[it].lat) }

    /** Zoom as the tiles count it (0: the world in one tile), with fractions, and the middle of the view in world units. */
    private var zoom = Double.NaN
    private var cx = (wx.min() + wx.max()) / 2
    private var cy = (wy.min() + wy.max()) / 2
    private var groups: List<Group> = emptyList()
    private var groupsKey = ""
    private val faces = HashMap<String, Face>()

    private val tile = dp(220f)
    private val sea = ColorUtils.blendARGB(ctx.col(R.color.bg), 0xFF7FA9C8.toInt(), 0.42f)
    private val landPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ctx.col(R.color.panel); style = Paint.Style.FILL }
    private val coast = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ColorUtils.blendARGB(sea, ctx.col(R.color.text), 0.28f); style = Paint.Style.STROKE; strokeWidth = ctx.dp(1).toFloat() * 0.8f }
    private val borderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ColorUtils.blendARGB(ctx.col(R.color.panel), ctx.col(R.color.text), 0.2f); style = Paint.Style.STROKE; strokeWidth = ctx.dp(1).toFloat() * 0.7f }
    private val ring = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ctx.col(R.color.panel); style = Paint.Style.STROKE; strokeWidth = ctx.dp(3).toFloat() }
    private val badgeRing = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ctx.col(R.color.panel); style = Paint.Style.FILL }
    private val shadow = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = 0x55000000; style = Paint.Style.FILL }
    private val blank = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ctx.col(R.color.accent); style = Paint.Style.FILL }
    private val badge = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ctx.col(R.color.accent); style = Paint.Style.FILL }
    private val badgeText = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ctx.col(R.color.accent_on); textAlign = Paint.Align.CENTER; textSize = ctx.dp(11).toFloat(); isFakeBoldText = true }
    private val creditBack = Paint().apply { color = 0xCCFFFFFF.toInt() }
    private val credit = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = 0xFF333333.toInt(); textSize = ctx.dp(10).toFloat(); textAlign = Paint.Align.RIGHT }
    private val bitmapPaint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val radius = ctx.dp(26).toFloat()
    /** Pictures that land within this of each other on the screen are one group. */
    private val cell = radius * 1.9f
    private val land = Path().apply { fillType = Path.FillType.EVEN_ODD }
    private val frontiers = Path()
    private val clip = Path()
    private var world: List<WorldMap.Line>? = WorldMap.get(ctx) { world = WorldMap.get(context) {}; invalidate() }

    /** Pixels in the world's width at this zoom. */
    private fun size() = tile * 2.0.pow(zoom)
    private fun sx(w: Double) = (width / 2 + (w - cx) * size()).toFloat()
    private fun sy(w: Double) = (height / 2 + (w - cy) * size()).toFloat()

    private fun fit() {
        val spanX = max(wx.max() - wx.min(), 1e-7)
        val spanY = max(wy.max() - wy.min(), 1e-7)
        val room = min((width - 2 * radius - cell) / spanX, (height - 2 * radius - cell) / spanY)
        zoom = (ln(room / tile) / ln(2.0)).coerceIn(MIN_ZOOM, maxZoom)
        groupsKey = ""
    }

    override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) { if (zoom.isNaN() && w > 0 && h > 0) fit() }

    /** Groups the pictures that are close on the screen; each shows the one nearest to the middle of its group. */
    private fun regroup() {
        val key = "$width/$height/$zoom/$cx/$cy"
        if (key == groupsKey) return
        groupsKey = key
        val byCell = HashMap<Long, MutableList<Int>>()
        for (i in spots.indices) {
            val px = sx(wx[i]); val py = sy(wy[i])
            if (px < -cell || py < -cell || px > width + cell || py > height + cell) continue
            val k = floor(px / cell).toLong() * 100_000 + floor(py / cell).toLong()
            byCell.getOrPut(k) { mutableListOf() } += i
        }
        groups = byCell.values.map { members ->
            val mx = members.sumOf { wx[it] } / members.size; val my = members.sumOf { wy[it] } / members.size
            val near = members.minBy { (wx[it] - mx) * (wx[it] - mx) + (wy[it] - my) * (wy[it] - my) }
            Group(sx(mx), sy(my), members.mapTo(ArrayList(members.size)) { spots[it] }).also { it.shown = spots[near] }
        }.onEach { g ->
            if (faces.size > 300) faces.clear()
            faces.getOrPut(g.shown.stem) { Face(context).also { Thumbs.load(context, space, g.shown.stem, it, null, 128) } }
        }.sortedBy { it.spots.size }
    }

    override fun onDraw(c: Canvas) {
        if (zoom.isNaN()) return
        c.drawColor(sea)
        drawWorld(c)
        drawTiles(c)
        regroup()
        // The smaller groups first: a big one is never hidden under a small one.
        for (g in groups) drawGroup(c, g)
        val text = "© OpenStreetMap contributors"
        val w = credit.measureText(text)
        c.drawRect(width - w - dp(10f), height - dp(16f), width.toFloat(), height.toFloat(), creditBack)
        c.drawText(text, width - dp(5f), height - dp(5f), credit)
    }

    private fun dp(v: Float) = v * resources.displayMetrics.density

    /** The tiles in view, each at its place; one that is not there yet is made up from a coarser one that is, until it arrives. */
    private fun drawTiles(c: Canvas) {
        val z = floor(zoom).toInt().coerceIn(0, OsmTiles.MAX_ZOOM)
        val n = 1 shl z
        val side = (size() / n).toFloat()
        val x0 = floor((cx - width / 2 / size()) * n).toInt()
        val x1 = floor((cx + width / 2 / size()) * n).toInt()
        val y0 = floor((cy - height / 2 / size()) * n).toInt().coerceAtLeast(0)
        val y1 = floor((cy + height / 2 / size()) * n).toInt().coerceAtMost(n - 1)
        for (ty in y0..y1) for (tx in x0..x1) {
            val wrapped = ((tx % n) + n) % n
            val left = sx(tx.toDouble() / n); val top = sy(ty.toDouble() / n)
            val dst = RectF(left, top, left + side + 0.5f, top + side + 0.5f)
            val exact = OsmTiles.get(context, z, wrapped, ty) { postInvalidate() }
            if (exact != null) { c.drawBitmap(exact, null, dst, bitmapPaint); continue }
            // The part of a coarser tile that covers this one.
            for (up in 1..4) {
                if (z - up < 0) break
                val parent = OsmTiles.peek(z - up, wrapped shr up, ty shr up) ?: continue
                val span = 256 shr up
                val src = Rect(((wrapped and ((1 shl up) - 1)) * span), ((ty and ((1 shl up) - 1)) * span), 0, 0)
                src.right = src.left + span; src.bottom = src.top + span
                c.drawBitmap(parent, src, dst, bitmapPaint)
                break
            }
        }
    }

    /** The world of the file in the app, under the tiles: what is seen at once, and without a network. */
    private fun drawWorld(c: Canvas) {
        val lines = world ?: return
        val sz = size()
        val l = cx - width / 2 / sz; val r = cx + width / 2 / sz; val t = cy - height / 2 / sz; val b = cy + height / 2 / sz
        land.rewind(); frontiers.rewind()
        for (line in lines) {
            val minX = (line.minX + 180) / 360.0; val maxX = (line.maxX + 180) / 360.0
            if (maxX < l || minX > r || mercatorY(line.maxY.toDouble()) > b || mercatorY(line.minY.toDouble()) < t) continue
            val path = if (line.border) frontiers else land
            val xy = line.xy
            var lastX = 0f; var lastY = 0f
            val n = xy.size / 2
            for (i in 0 until n) {
                val px = sx((xy[2 * i] + 180) / 360.0)
                val py = sy(mercatorY(xy[2 * i + 1].toDouble()))
                if (i == 0) { path.moveTo(px, py); lastX = px; lastY = py }
                else if (abs(px - lastX) >= 1f || abs(py - lastY) >= 1f || i == n - 1) { path.lineTo(px, py); lastX = px; lastY = py }
            }
            if (!line.border) path.close()
        }
        c.drawPath(land, landPaint)
        c.drawPath(land, coast)
        c.drawPath(frontiers, borderPaint)
    }

    /** A round thumbnail of one picture of the group, and how many there are. */
    private fun drawGroup(c: Canvas, g: Group) {
        val r = radius + if (g.spots.size > 1) min(dp(6f), (g.spots.size - 1).toFloat()) else 0f
        c.drawCircle(g.x, g.y + dp(1.5f), r + dp(1f), shadow)
        val d = faces[g.shown.stem]?.drawable
        if (d == null) c.drawCircle(g.x, g.y, r, blank)
        else {
            val w = d.intrinsicWidth; val h = d.intrinsicHeight
            // Cropped to the square, centred, like the grid does.
            val k = if (w > 0 && h > 0) max(2 * r / w, 2 * r / h) else 1f
            val dw = if (w > 0) w * k else 2 * r; val dh = if (h > 0) h * k else 2 * r
            clip.rewind(); clip.addCircle(g.x, g.y, r, Path.Direction.CW)
            c.save(); c.clipPath(clip)
            d.setBounds((g.x - dw / 2).toInt(), (g.y - dh / 2).toInt(), (g.x + dw / 2).toInt(), (g.y + dh / 2).toInt())
            d.draw(c); c.restore()
        }
        c.drawCircle(g.x, g.y, r, ring)
        val n = g.spots.size
        if (n > 1) {
            val text = if (n >= 10_000) "${n / 1000}k" else n.toString()
            val bw = max(dp(11f) * 2, badgeText.measureText(text) + dp(10f)) / 2
            val bx = g.x + r * 0.72f; val by = g.y - r * 0.72f
            c.drawRoundRect(bx - bw, by - dp(11f), bx + bw, by + dp(11f), dp(11f), dp(11f), badgeRing)
            c.drawRoundRect(bx - bw + dp(2f), by - dp(9f), bx + bw - dp(2f), by + dp(9f), dp(9f), dp(9f), badge)
            c.drawText(text, bx, by + badgeText.textSize / 3, badgeText)
        }
    }

    // ---- Touch --------------------------------------------------------------------------------

    /** Zooms by `factor` keeping what is under (px, py) where it is. */
    private fun zoomBy(factor: Double, px: Float, py: Float) {
        val next = (zoom + ln(factor) / ln(2.0)).coerceIn(MIN_ZOOM, maxZoom)
        val underX = cx + (px - width / 2) / size(); val underY = cy + (py - height / 2) / size()
        zoom = next
        cx = underX - (px - width / 2) / size(); cy = underY - (py - height / 2) / size()
        keepInside()
        invalidate()
    }

    /** The map is not left: the middle of the view stays on the world. */
    private fun keepInside() {
        cx = ((cx % 1) + 1) % 1
        cy = cy.coerceIn(0.0, 1.0)
    }

    private val pinch = ScaleGestureDetector(context, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
        override fun onScale(d: ScaleGestureDetector): Boolean { zoomBy(d.scaleFactor.toDouble(), d.focusX, d.focusY); return true }
    })

    private val gestures = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent) = true
        override fun onScroll(a: MotionEvent?, b: MotionEvent, dx: Float, dy: Float): Boolean {
            if (pinch.isInProgress) return false
            cx += dx / size(); cy += dy / size()
            keepInside(); invalidate(); return true
        }
        override fun onSingleTapUp(e: MotionEvent): Boolean {
            val hit = groups.filter { hypot(it.x - e.x, it.y - e.y) <= radius + dp(8f) }.minByOrNull { hypot(it.x - e.x, it.y - e.y) }
            if (hit != null) onOpen(hit.spots.toList())
            return hit != null
        }
        override fun onDoubleTap(e: MotionEvent): Boolean { zoomBy(2.0, e.x, e.y); return true }
    })

    override fun onTouchEvent(e: MotionEvent): Boolean {
        parent?.requestDisallowInterceptTouchEvent(true)
        pinch.onTouchEvent(e)
        gestures.onTouchEvent(e)
        return true
    }

    private companion object {
        const val MIN_ZOOM = 1.0
        const val MAX_ZOOM = OsmTiles.MAX_ZOOM.toDouble()

        /** Latitude in degrees → 0 (north edge of the map) to 1 (south edge), as the tiles are laid out. */
        fun mercatorY(lat: Double): Double {
            val phi = Math.toRadians(lat.coerceIn(-85.0511, 85.0511))
            return 0.5 - ln(tan(PI / 4 + phi / 2)) / (2 * PI)
        }
    }
}
