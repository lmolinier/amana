package fr.sentiens.amana

import android.app.Dialog
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.graphics.Typeface
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import android.view.GestureDetector
import android.view.Gravity
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.MediaController
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import android.widget.VideoView
import android.media.ExifInterface
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import java.io.File
import java.util.concurrent.Executors
import uniffi.amana_ffi.EntryInfo
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/** What a file is, from its name: how the file explorer draws it and how the preview shows it. */
enum class Kind(val label: Int) { FOLDER(0), IMAGE(1), VIDEO(2), AUDIO(3), PDF(4), TEXT(5), ARCHIVE(6), OTHER(7) }

private val TEXTS = setOf(
    "txt", "md", "markdown", "log", "json", "csv", "tsv", "xml", "yml", "yaml", "toml", "ini", "conf", "cfg", "properties",
    "html", "htm", "css", "js", "ts", "kt", "java", "rs", "py", "sh", "c", "h", "cpp", "go", "rb", "php", "sql", "gradle",
)
private val VIDEOS = setOf("mp4", "m4v", "mov", "mkv", "webm", "3gp", "avi")
private val AUDIOS = setOf("mp3", "m4a", "aac", "ogg", "oga", "opus", "wav", "flac")
private val ARCHIVES = setOf("zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar")

fun kindOf(name: String, isDir: Boolean = false): Kind {
    if (isDir) return Kind.FOLDER
    val ext = name.substringAfterLast('.', "").lowercase()
    return when {
        isPicture(name) -> Kind.IMAGE
        ext in VIDEOS -> Kind.VIDEO
        ext in AUDIOS -> Kind.AUDIO
        ext == "pdf" -> Kind.PDF
        ext in TEXTS -> Kind.TEXT
        ext in ARCHIVES -> Kind.ARCHIVE
        else -> Kind.OTHER
    }
}

/**
 * A file shown inside the app, without handing it to another one: pictures (pinch to zoom, swipe
 * for the next), text, PDF, video and sound. Anything else gets its details and a way to open it
 * elsewhere. The file is fetched once into the cache.
 */
class Preview(
    private val ctx: MainActivity,
    private val space: String,
    private val folder: String,
    private val files: List<EntryInfo>,
    private var index: Int,
    private val external: (EntryInfo) -> Unit,
) {
    private val dialog = Dialog(ctx, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
    private val name = ctx.text("", 16f, weight = 600).apply { setTextColor(WHITE); setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.MIDDLE }
    private val sub = ctx.text("", 12f).apply { setTextColor(0xFFCBBFB2.toInt()); setSingleLine() }
    private val body = FrameLayout(ctx)
    private var token = 0
    private var cleanup: (() -> Unit)? = null

    fun show() {
        val root = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setBackgroundColor(0xFF111111.toInt()) }
        val top = LinearLayout(ctx).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ctx.dp(8), ctx.dp(28), ctx.dp(8), ctx.dp(8))
            setBackgroundColor(0xFF1B1B1B.toInt())
        }
        top.addView(ctx.iconButton(R.drawable.ic_close) { dialog.dismiss() }.white())
        top.addView(LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; addView(name); addView(sub) }, LinearLayout.LayoutParams(0, -2, 1f))
        top.addView(ctx.iconButton(R.drawable.ic_more) { menu() }.white())
        root.addView(top, LinearLayout.LayoutParams(-1, -2))
        root.addView(body, LinearLayout.LayoutParams(-1, 0, 1f))
        dialog.setContentView(root)
        ctx.viewer = dialog
        dialog.setOnDismissListener { cleanup?.invoke(); token++; if (ctx.viewer === dialog) ctx.viewer = null }
        dialog.show()
        open()
    }

    private fun View.white() = apply { ((this as FrameLayout).getChildAt(0) as ImageView).setColorFilter(WHITE) }

    private fun menu() {
        ctx.menu(files[index].name, listOf(
            ctx.s(R.string.share_title) to { shareWithSystem(ctx, space, if (folder.isEmpty()) files[index].name else "$folder/${files[index].name}") },
            ctx.s(R.string.preview_open_with) to { external(files[index]) },
        ))
    }

    private fun go(by: Int) {
        val next = index + by
        if (next in files.indices) { index = next; open() }
    }

    private fun open() {
        val e = files[index]
        val mine = ++token
        cleanup?.invoke(); cleanup = null
        name.text = e.name
        sub.text = listOfNotNull(
            if (files.size > 1) "${index + 1} / ${files.size}" else null,
            size(e.size.toLong()), day(e.modified.toLong()).ifEmpty { null },
        ).joinToString(" · ")
        body.removeAllViews()
        val kind = kindOf(e.name)
        if (kind == Kind.ARCHIVE || kind == Kind.OTHER) { details(e, kind); return }
        body.addView(waiting(ctx.s(R.string.preview_loading)))
        val path = if (folder.isEmpty()) e.name else "$folder/${e.name}"
        Node.async(ctx, { c -> fetch(ctx, c, space, path, e) }) { r ->
            if (mine != token) return@async
            body.removeAllViews()
            r.onFailure { details(e, kind, Node.message(it)) }
            r.onSuccess { file ->
                runCatching { render(kind, file, e) }.onFailure { details(e, kind, it.message) }
            }
        }
    }

    private fun waiting(text: String) = LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL; gravity = Gravity.CENTER
        addView(ProgressBar(ctx))
        addView(ctx.text(text, 14f).apply { setTextColor(0xFFCBBFB2.toInt()); setPadding(0, ctx.dp(12), 0, 0) })
        layoutParams = FrameLayout.LayoutParams(-1, -1)
        appearAfter()
    }

    private fun render(kind: Kind, file: File, e: EntryInfo) {
        when (kind) {
            Kind.IMAGE -> image(file)
            Kind.TEXT -> text(file, e)
            Kind.PDF -> pdf(file)
            Kind.VIDEO, Kind.AUDIO -> media(file)
            else -> details(e, kind)
        }
    }

    private fun image(file: File) {
        val view = ZoomImage(ctx) { go(it) }
        body.addView(view, FrameLayout.LayoutParams(-1, -1))
        val mine = token
        Node.async(ctx, { decodeFor(file) to MotionPhoto.videoStart(file) }) { r ->
            if (mine != token) return@async
            r.onSuccess { (b, motion) ->
                if (b == null) { details(files[index], Kind.IMAGE); return@onSuccess }
                view.setBitmap(b)
                // A motion photo: its video is in the file, a tap away.
                if (motion >= 0) body.addView(
                    ctx.pill(ctx.s(R.string.preview_motion), true) { playMotion(file, motion, view) },
                    FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.END).apply { setMargins(0, 0, ctx.dp(16), ctx.dp(24)) },
                )
            }.onFailure { details(files[index], Kind.IMAGE, it.message) }
        }
    }

    /** The video of a motion photo, over the picture: it loops, and a tap brings the picture back. */
    private fun playMotion(file: File, start: Long, picture: View) {
        val mine = token
        Node.async(ctx, { MotionPhoto.extract(ctx, file, start) }) { r ->
            if (mine != token) return@async
            r.onFailure { ctx.toast(ctx.s(R.string.preview_failed)) }
            r.onSuccess { video ->
                val view = VideoView(ctx)
                val back = {
                    runCatching { view.stopPlayback() }
                    body.removeView(view)
                    cleanup = null
                    picture.visibility = View.VISIBLE
                }
                view.setVideoPath(video.path)
                view.setOnPreparedListener { it.isLooping = true; picture.visibility = View.INVISIBLE; view.start() }
                view.setOnErrorListener { _, _, _ -> back(); ctx.toast(ctx.s(R.string.preview_failed)); true }
                view.setOnClickListener { back() }
                body.addView(view, FrameLayout.LayoutParams(-1, -1, Gravity.CENTER))
                cleanup = { runCatching { view.stopPlayback() } }
            }
        }
    }

    private fun text(file: File, e: EntryInfo) {
        val bytes = file.inputStream().use { it.readNBytes(MAX_TEXT) }
        if (bytes.any { it == 0.toByte() }) { details(e, Kind.OTHER); return }
        val shown = String(bytes, Charsets.UTF_8)
        val view = TextView(ctx).apply {
            text = shown; textSize = 13f; typeface = Typeface.MONOSPACE; setTextIsSelectable(true)
            setTextColor(0xFFEDE6DA.toInt()); setPadding(ctx.dp(16), ctx.dp(12), ctx.dp(16), ctx.dp(32))
        }
        val scroll = ScrollView(ctx).apply { addView(view) }
        body.addView(scroll, FrameLayout.LayoutParams(-1, -1))
        if (file.length() > MAX_TEXT) sub.text = "${sub.text} · ${ctx.s(R.string.preview_truncated)}"
    }

    private fun pdf(file: File) {
        val pfd = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
        val renderer = PdfRenderer(pfd)
        // PdfRenderer opens one page at a time: a single thread draws them all.
        val worker = Executors.newSingleThreadExecutor()
        val width = ctx.resources.displayMetrics.widthPixels
        val list = RecyclerView(ctx).apply {
            layoutManager = LinearLayoutManager(ctx)
            setBackgroundColor(0xFF2A2A2A.toInt())
            adapter = Rows<Int>(
                { ImageView(ctx).apply { layoutParams = RecyclerView.LayoutParams(-1, ctx.dp(400)); setBackgroundColor(WHITE); setPadding(0, 0, 0, ctx.dp(1)) } },
                { v, page ->
                    val img = v as ImageView
                    img.tag = page
                    img.setImageDrawable(null)
                    worker.execute {
                        val bmp = synchronized(renderer) {
                            runCatching {
                                renderer.openPage(page).use { p ->
                                    val h = (width.toFloat() * p.height / p.width).toInt()
                                    Bitmap.createBitmap(width, h, Bitmap.Config.ARGB_8888).also { b -> b.eraseColor(WHITE); p.render(b, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY) }
                                }
                            }.getOrNull()
                        }
                        img.post {
                            if (img.tag == page && bmp != null) {
                                img.layoutParams = img.layoutParams.apply { height = bmp.height }
                                img.setImageBitmap(bmp)
                            }
                        }
                    }
                },
            ).also { it.items = (0 until renderer.pageCount).toList() }
        }
        body.addView(list, FrameLayout.LayoutParams(-1, -1))
        sub.text = "${sub.text} · ${ctx.resources.getQuantityString(R.plurals.preview_pages, renderer.pageCount, renderer.pageCount)}"
        cleanup = { worker.execute { synchronized(renderer) { runCatching { renderer.close(); pfd.close() } } }; worker.shutdown() }
    }

    private fun media(file: File) {
        val video = VideoView(ctx)
        val controls = MediaController(ctx)
        controls.setAnchorView(body)
        video.setMediaController(controls)
        video.setVideoPath(file.path)
        video.setOnPreparedListener { video.start() }
        video.setOnErrorListener { _, _, _ -> body.removeAllViews(); details(files[index], kindOf(files[index].name), ctx.s(R.string.preview_failed)); true }
        body.addView(video, FrameLayout.LayoutParams(-1, -1, Gravity.CENTER))
        cleanup = { runCatching { controls.hide(); video.stopPlayback() } }
    }

    /** No preview: what is known of the file, and a way to open it elsewhere. */
    private fun details(e: EntryInfo, kind: Kind, error: String? = null) {
        body.removeAllViews()
        val box = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; gravity = Gravity.CENTER; setPadding(ctx.dp(32), 0, ctx.dp(32), 0) }
        box.addView(fileBadge(ctx, e.name, kind, 72))
        box.addView(ctx.text(e.name, 17f, weight = 600).apply { setTextColor(WHITE); gravity = Gravity.CENTER; setPadding(0, ctx.dp(16), 0, ctx.dp(4)) })
        box.addView(ctx.text(error ?: ctx.s(R.string.preview_none), 14f).apply { setTextColor(0xFFCBBFB2.toInt()); gravity = Gravity.CENTER })
        box.addView(ctx.pill(ctx.s(R.string.preview_open_with), true) { external(e) }, LinearLayout.LayoutParams(-2, -2).apply { topMargin = ctx.dp(20) })
        body.addView(box, FrameLayout.LayoutParams(-1, -1))
    }

    companion object {
        private const val WHITE = 0xFFFFFFFF.toInt()
        private const val MAX_TEXT = 512 * 1024

        /** The file in the cache, fetched if it is not there (or has changed since). */
        fun fetch(ctx: Context, c: uniffi.amana_ffi.AmanaClient, space: String, path: String, e: EntryInfo): File {
            val dir = File(ctx.cacheDir, "preview/${Accounts.activeId(ctx)}")
            val key = "%08x".format("$space/$path".hashCode()) + "-${e.size}-${e.modified}." + e.name.substringAfterLast('.', "bin").take(8)
            val file = File(dir, key)
            if (file.exists()) { file.setLastModified(System.currentTimeMillis()); return file }
            dir.mkdirs()
            val part = File.createTempFile(".part", ".tmp", dir)
            try {
                c.download(space, path, part.path)
                if (!part.renameTo(file)) throw java.io.IOException("cache")
            } finally { part.delete() }
            trim(dir, CacheSettings.limit(ctx, CacheSettings.Kind.PREVIEWS))
            return file
        }

        private fun trim(dir: File, limit: Long) {
            val all = dir.listFiles()?.filter { it.isFile && !it.name.startsWith(".") }?.map { it to it.lastModified() }?.sortedBy { it.second } ?: return
            var total = all.sumOf { it.first.length() }
            for ((f, _) in all) { if (total <= limit) break; total -= f.length(); f.delete() }
        }

        /** A picture at screen size, turned the way the camera meant. */
        fun decodeFor(file: File, max: Int = 2048): Bitmap? {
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
    }
}

/** The colour of each kind of file: its badge in the explorer. */
fun kindColor(kind: Kind) = when (kind) {
    Kind.FOLDER -> R.color.amana_saffron
    Kind.IMAGE -> R.color.ok
    Kind.VIDEO -> R.color.accent
    Kind.AUDIO -> R.color.warn
    Kind.PDF -> R.color.bad
    Kind.TEXT -> R.color.muted
    Kind.ARCHIVE -> R.color.warn
    Kind.OTHER -> R.color.muted
}

/** A folder, or a tile with the file's extension in the colour of its kind. */
fun fileBadge(ctx: Context, name: String, kind: Kind, sizeDp: Int): View {
    val color = ctx.col(kindColor(kind))
    if (kind == Kind.FOLDER) return ImageView(ctx).apply {
        setImageResource(R.drawable.ic_folder); setColorFilter(color)
        scaleType = ImageView.ScaleType.FIT_CENTER
        setPadding(ctx.dp(sizeDp / 8), ctx.dp(sizeDp / 8), ctx.dp(sizeDp / 8), ctx.dp(sizeDp / 8))
        layoutParams = LinearLayout.LayoutParams(ctx.dp(sizeDp), ctx.dp(sizeDp))
    }
    val ext = name.substringAfterLast('.', "").uppercase().take(4)
    return TextView(ctx).apply {
        text = ext.ifEmpty { "·" }
        gravity = Gravity.CENTER
        textSize = if (sizeDp >= 60) 18f else 11f
        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
        setTextColor(color)
        background = ctx.shape((color and 0x00FFFFFF) or 0x24000000, if (sizeDp >= 60) 16 else 8, (color and 0x00FFFFFF) or 0x55000000)
        layoutParams = LinearLayout.LayoutParams(ctx.dp(sizeDp), ctx.dp(sizeDp))
    }
}

/** A picture to look at: pinch or double tap to zoom, drag when zoomed, swipe to go to the next. */
private class ZoomImage(ctx: Context, private val swipe: (Int) -> Unit) : ImageView(ctx) {
    private val m = Matrix()
    private var fit = 1f
    private var scale = 1f
    private val vals = FloatArray(9)

    init { scaleType = ScaleType.MATRIX; setBackgroundColor(0xFF000000.toInt()) }

    private val pinch = ScaleGestureDetector(ctx, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
        override fun onScale(d: ScaleGestureDetector): Boolean {
            val to = (scale * d.scaleFactor).coerceIn(fit, fit * 6)
            m.postScale(to / scale, to / scale, d.focusX, d.focusY); scale = to; clamp(); return true
        }
    })
    private val taps = GestureDetector(ctx, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent) = true
        override fun onDoubleTap(e: MotionEvent): Boolean {
            val to = if (scale > fit * 1.05f) fit else fit * 3
            m.postScale(to / scale, to / scale, e.x, e.y); scale = to; clamp(); return true
        }
        override fun onScroll(a: MotionEvent?, b: MotionEvent, dx: Float, dy: Float): Boolean {
            if (scale <= fit * 1.02f || pinch.isInProgress) return false
            m.postTranslate(-dx, -dy); clamp(); return true
        }
        override fun onFling(a: MotionEvent?, b: MotionEvent, vx: Float, vy: Float): Boolean {
            if (scale > fit * 1.02f || abs(vx) < 800 || abs(vx) < abs(vy)) return false
            swipe(if (vx < 0) 1 else -1); return true
        }
    })

    fun setBitmap(b: Bitmap) { setImageBitmap(b); resetFit() }

    private fun resetFit() {
        val d = drawable ?: return
        if (width == 0) { post { resetFit() }; return }
        fit = min(width.toFloat() / d.intrinsicWidth, height.toFloat() / d.intrinsicHeight)
        scale = fit
        m.reset(); m.postScale(fit, fit)
        m.postTranslate((width - d.intrinsicWidth * fit) / 2, (height - d.intrinsicHeight * fit) / 2)
        imageMatrix = m
    }

    /** Keeps the picture from leaving the screen. */
    private fun clamp() {
        val d = drawable ?: return
        m.getValues(vals)
        val w = d.intrinsicWidth * vals[Matrix.MSCALE_X]; val h = d.intrinsicHeight * vals[Matrix.MSCALE_Y]
        var x = vals[Matrix.MTRANS_X]; var y = vals[Matrix.MTRANS_Y]
        x = if (w <= width) (width - w) / 2 else x.coerceIn(width - w, 0f)
        y = if (h <= height) (height - h) / 2 else y.coerceIn(height - h, 0f)
        m.postTranslate(x - vals[Matrix.MTRANS_X], y - vals[Matrix.MTRANS_Y])
        imageMatrix = m
    }

    override fun onTouchEvent(e: MotionEvent): Boolean {
        pinch.onTouchEvent(e); taps.onTouchEvent(e)
        parent?.requestDisallowInterceptTouchEvent(scale > fit * 1.02f)
        return true
    }

    override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) { super.onSizeChanged(w, h, ow, oh); resetFit() }
}
