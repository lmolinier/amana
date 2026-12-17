package fr.sentiens.amana

import android.view.MotionEvent
import androidx.recyclerview.widget.RecyclerView
import android.app.AlertDialog
import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import java.text.DateFormat
import java.util.Date

// The look of the web interface (warm ivory and terracotta, rounded, airy), in plain views.

fun Context.dp(v: Number) = (v.toFloat() * resources.displayMetrics.density).toInt()
fun Context.col(id: Int) = getColor(id)

fun Context.shape(fill: Int, radius: Number = 14, stroke: Int = 0) = GradientDrawable().apply {
    setColor(fill)
    cornerRadius = dp(radius).toFloat()
    if (stroke != 0) setStroke(dp(1), stroke)
}

/** A background that answers to touch. */
fun Context.pressable(fill: Int, radius: Number = 14, stroke: Int = 0) = RippleDrawable(
    ColorStateList.valueOf(col(R.color.accent_soft)),
    shape(fill, radius, stroke),
    shape(0xFFFFFFFF.toInt(), radius),
)

fun Context.text(
    s: CharSequence,
    size: Float = 15f,
    color: Int = R.color.text,
    weight: Int = 400,
    display: Boolean = false,
) = TextView(this).apply {
    text = s
    textSize = size
    setTextColor(col(color))
    typeface = if (display || weight >= 600) Typeface.create("sans-serif-medium", Typeface.NORMAL) else Typeface.DEFAULT
}

fun Context.muted(s: CharSequence, size: Float = 13f) = text(s, size, R.color.muted)

fun Context.heading(s: CharSequence) = text(s, 26f, display = true)

fun Context.icon(res: Int, tint: Int = R.color.muted, size: Number = 24) = ImageView(this).apply {
    setImageResource(res)
    setColorFilter(col(tint))
    layoutParams = LinearLayout.LayoutParams(dp(size), dp(size))
}

/** What a pictogram button does, for screen readers. */
private fun Context.describe(res: Int) = when (resources.getResourceEntryName(res)) {
    "ic_back" -> getString(R.string.action_back); "ic_plus" -> getString(R.string.action_add)
    "ic_more" -> getString(R.string.action_more); "ic_close" -> getString(R.string.action_close)
    "ic_album" -> getString(R.string.action_add_to_album); "ic_delete" -> getString(R.string.action_delete)
    "ic_info" -> getString(R.string.action_details)
    else -> null
}

fun Context.iconButton(res: Int, tint: Int = R.color.muted, onClick: () -> Unit) = FrameLayout(this).apply {
    layoutParams = LinearLayout.LayoutParams(dp(48), dp(48))
    contentDescription = describe(res)
    background = pressable(0, 24)
    addView(icon(res, tint).apply { layoutParams = FrameLayout.LayoutParams(dp(22), dp(22), Gravity.CENTER) })
    isClickable = true
    setOnClickListener { onClick() }
}

fun Context.pill(label: String, primary: Boolean = false, onClick: () -> Unit) = TextView(this).apply {
    text = label
    textSize = 14f
    typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
    gravity = Gravity.CENTER
    setPadding(dp(18), dp(10), dp(18), dp(10))
    setTextColor(col(if (primary) R.color.accent_on else R.color.text))
    background = pressable(col(if (primary) R.color.accent else R.color.panel), 999, if (primary) 0 else col(R.color.line))
    isClickable = true
    setOnClickListener { onClick() }
}

fun Context.chip(label: String, on: Boolean, onClick: () -> Unit) = TextView(this).apply {
    text = label
    textSize = 14f
    gravity = Gravity.CENTER
    setPadding(dp(14), dp(7), dp(14), dp(7))
    setTextColor(col(if (on) R.color.accent_on else R.color.text))
    background = pressable(col(if (on) R.color.accent else R.color.panel), 999, if (on) 0 else col(R.color.line))
    isClickable = true
    setOnClickListener { onClick() }
}

/** A row of chips that scrolls sideways. */
fun Context.chips(items: List<Pair<String, Boolean>>, onClick: (Int) -> Unit) = HorizontalScrollView(this).apply {
    isHorizontalScrollBarEnabled = false
    val row = LinearLayout(context).apply { orientation = LinearLayout.HORIZONTAL }
    items.forEachIndexed { i, (label, on) ->
        row.addView(
            chip(label, on) { onClick(i) },
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                .apply { rightMargin = dp(8) },
        )
    }
    addView(row)
}

fun Context.card(vararg children: View) = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    setPadding(dp(18), dp(16), dp(18), dp(16))
    background = shape(col(R.color.panel), 16, col(R.color.line))
    elevation = dp(1).toFloat()
    children.forEach { addView(it) }
}

fun Context.field(hint: String, value: String = "", multiline: Boolean = false) = EditText(this).apply {
    this.hint = hint
    setText(value)
    textSize = 14f
    setTextColor(col(R.color.text))
    setHintTextColor(col(R.color.muted))
    background = shape(col(R.color.bg), 10, col(R.color.line))
    setPadding(dp(13), dp(10), dp(13), dp(10))
    inputType = InputType.TYPE_CLASS_TEXT or if (multiline) InputType.TYPE_TEXT_FLAG_MULTI_LINE else 0
    if (!multiline) setSingleLine()
    importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
}

fun Context.toast(s: String) = Toast.makeText(this, s, Toast.LENGTH_SHORT).show()

fun Context.askText(title: String, initial: String = "", ok: String = getString(R.string.dialog_ok), hint: String = "", allowEmpty: Boolean = false, then: (String) -> Unit) {
    val input = field(hint, initial).apply { setSelection(text.length) }
    val box = FrameLayout(this).apply { setPadding(dp(20), dp(8), dp(20), 0); addView(input) }
    AlertDialog.Builder(this, R.style.Theme_Amana_Dialog)
        .setTitle(title).setView(box).setNegativeButton(R.string.dialog_cancel, null)
        .setPositiveButton(ok) { _, _ -> input.text.toString().trim().takeIf { allowEmpty || it.isNotEmpty() }?.let(then) }
        .show()
}

/** Asks for a passphrase. */
fun Context.askPassphrase(title: String, message: String?, ok: String, then: (String) -> Unit) {
    val input = field(getString(R.string.dialog_passphrase)).apply {
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
    }
    val box = FrameLayout(this).apply { setPadding(dp(20), dp(8), dp(20), 0); addView(input) }
    AlertDialog.Builder(this, R.style.Theme_Amana_Dialog)
        .setTitle(title).apply { if (message != null) setMessage(message) }.setView(box)
        .setNegativeButton(R.string.dialog_cancel, null)
        .setPositiveButton(ok) { _, _ -> input.text.toString().takeIf { it.isNotEmpty() }?.let(then) }
        .show()
}

/** Asks for a new passphrase, typed twice. */
fun Context.askNewPassphrase(title: String, ok: String, then: (String) -> Unit) {
    fun secret(hint: String) = field(hint).apply {
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
    }
    val first = secret(getString(R.string.dialog_passphrase))
    val again = secret(getString(R.string.dialog_passphrase_again))
    val box = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(20), dp(8), dp(20), 0)
        addView(first)
        addView(again, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(10) })
    }
    val dialog = AlertDialog.Builder(this, R.style.Theme_Amana_Dialog)
        .setTitle(title).setView(box).setNegativeButton(R.string.dialog_cancel, null)
        .setPositiveButton(ok, null).show()
    // Kept open when the two do not match: what was typed is not lost.
    dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
        val a = first.text.toString()
        when {
            a.isEmpty() -> first.error = getString(R.string.dialog_passphrase_choose)
            a != again.text.toString() -> again.error = getString(R.string.dialog_passphrases_differ)
            else -> { dialog.dismiss(); then(a) }
        }
    }
}

/** Shows what is given only once (a recovery phrase), until the person says it is kept. */
fun Context.showSecretOnce(title: String, message: String, secret: String, then: () -> Unit) {
    val phrase = text(secret, 16f).apply { setTextIsSelectable(true); setPadding(dp(20), dp(8), dp(20), 0) }
    AlertDialog.Builder(this, R.style.Theme_Amana_Dialog)
        .setTitle(title).setMessage(message).setView(phrase).setCancelable(false)
        .setNeutralButton(R.string.dialog_copy, null)
        .setPositiveButton(R.string.dialog_wrote_it_down) { _, _ -> then() }
        .show().also { d ->
            d.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener {
                (getSystemService(Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager)
                    .setPrimaryClip(android.content.ClipData.newPlainText("recovery phrase", secret))
                toast(getString(R.string.dialog_copied))
            }
        }
}

fun Context.confirm(title: String, message: String, action: String, then: () -> Unit) {
    AlertDialog.Builder(this, R.style.Theme_Amana_Dialog)
        .setTitle(title).setMessage(message).setNegativeButton(R.string.dialog_cancel, null)
        .setPositiveButton(action) { _, _ -> then() }.show()
}

fun Context.menu(title: String?, items: List<Pair<String, () -> Unit>>) {
    AlertDialog.Builder(this, R.style.Theme_Amana_Dialog)
        .apply { if (title != null) setTitle(title) }
        .setItems(items.map { it.first }.toTypedArray()) { _, i -> items[i].second() }
        .show()
}

/** How long a wait lasts before it is shown: most are shorter, and a spinner that flashes is noise. */
const val SPINNER_DELAY_MS = 1000L

/**
 * Hides the view, and shows it if it is still on screen [delay] later: put on what says "wait",
 * so that only the waits that last are shown.
 */
fun <T : View> T.appearAfter(delay: Long = SPINNER_DELAY_MS): T = apply {
    visibility = View.INVISIBLE
    postDelayed({ if (isAttachedToWindow) visibility = View.VISIBLE }, delay)
}

/** A spinner in the middle of what is left of the screen, shown after a second of waiting. */
fun Context.loadingView() = FrameLayout(this).apply {
    addView(android.widget.ProgressBar(context).apply { isIndeterminate = true }.appearAfter(), FrameLayout.LayoutParams(dp(32), dp(32), Gravity.CENTER))
}

/** Shown when a screen has nothing to list. */
fun Context.empty(icon: Int, title: String, hint: String, action: View? = null) = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    gravity = Gravity.CENTER
    setPadding(dp(32), dp(48), dp(32), dp(32))
    addView(FrameLayout(context).apply {
        background = shape(col(R.color.accent_soft), 40)
        addView(icon(icon, R.color.accent, 32).apply { layoutParams = FrameLayout.LayoutParams(dp(32), dp(32), Gravity.CENTER) })
        layoutParams = LinearLayout.LayoutParams(dp(80), dp(80))
    })
    addView(text(title, 18f, display = true).apply { gravity = Gravity.CENTER; setPadding(0, dp(16), 0, dp(4)) })
    addView(muted(hint, 14f).apply { gravity = Gravity.CENTER })
    if (action != null) addView(action, LinearLayout.LayoutParams(-2, -2).apply { topMargin = dp(18) })
}

fun size(bytes: Long): String = when {
    bytes < 1024 -> "$bytes B"
    bytes < 1024 * 1024 -> "%.0f KB".format(bytes / 1024.0)
    bytes < 1024L * 1024 * 1024 -> "%.1f MB".format(bytes / 1048576.0)
    else -> "%.2f GB".format(bytes / 1073741824.0)
}

fun day(secs: Long): String =
    if (secs <= 0) "" else DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(secs * 1000))

fun View.lp(w: Int = ViewGroup.LayoutParams.MATCH_PARENT, h: Int = ViewGroup.LayoutParams.WRAP_CONTENT) =
    apply { layoutParams = ViewGroup.MarginLayoutParams(w, h) }

/**
 * Pulled down from the top of the list (one finger, past 96 dp): [action] runs once for the
 * gesture, with a tick under the finger. The touch is left to the list, which still scrolls.
 */
fun RecyclerView.onPullDown(action: () -> Unit) {
    addOnItemTouchListener(object : RecyclerView.SimpleOnItemTouchListener() {
        private var startY = 0f
        private var spent = false
        override fun onInterceptTouchEvent(r: RecyclerView, e: MotionEvent): Boolean {
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> { startY = e.y; spent = r.canScrollVertically(-1) }
                MotionEvent.ACTION_POINTER_DOWN -> spent = true
                MotionEvent.ACTION_MOVE -> if (r.canScrollVertically(-1)) spent = true
                    else if (!spent && e.y - startY > 96 * r.resources.displayMetrics.density) {
                        spent = true
                        r.performHapticFeedback(android.view.HapticFeedbackConstants.CONTEXT_CLICK)
                        action()
                    }
            }
            return false
        }
    })
}

/**
 * A picture that shows its cover cropped around a face, when it is told where the face is
 * (`focus`: x, y, width, height as fractions of the picture): the face centred and about 40% of
 * the width. Without a focus, or for what is not a photo (a placeholder), it crops at the centre.
 */
class FaceImageView(ctx: Context) : android.widget.ImageView(ctx) {
    var focus: List<Float>? = null
        set(value) { field = value; fit(); invalidate() }

    /** How the face is shown over the picture: [PeopleSettings.MARK_NONE], `MARK_FRAME` or `MARK_FADE`. */
    var mark: Int = PeopleSettings.MARK_NONE
        set(value) { field = value; invalidate() }

    private val paint = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)

    init { scaleType = ScaleType.CENTER_CROP }

    override fun setImageDrawable(d: android.graphics.drawable.Drawable?) { super.setImageDrawable(d); fit() }

    override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) { super.onSizeChanged(w, h, ow, oh); fit() }

    override fun onDraw(canvas: android.graphics.Canvas) {
        super.onDraw(canvas)
        val f = focus
        val d = drawable
        if (mark == PeopleSettings.MARK_NONE || f == null || f.size < 4 || scaleType != ScaleType.MATRIX || d == null) return
        val box = android.graphics.RectF(f[0] * d.intrinsicWidth, f[1] * d.intrinsicHeight, (f[0] + f[2]) * d.intrinsicWidth, (f[1] + f[3]) * d.intrinsicHeight)
        imageMatrix.mapRect(box)
        val pad = box.width() * 0.12f
        box.inset(-pad, -pad)
        if (mark == PeopleSettings.MARK_FRAME) {
            paint.shader = null
            paint.style = android.graphics.Paint.Style.STROKE
            paint.strokeWidth = resources.displayMetrics.density * 2f
            paint.color = 0xF2FFFFFF.toInt()
            val r = box.width() * 0.18f
            canvas.drawRoundRect(box, r, r, paint)
        } else {
            // Clear on the face, darker and darker away from it.
            val radius = maxOf(box.width(), box.height()) / 2f
            paint.style = android.graphics.Paint.Style.FILL
            paint.shader = android.graphics.RadialGradient(
                box.centerX(), box.centerY(), radius * 2.2f,
                intArrayOf(0, 0, 0xB0000000.toInt()), floatArrayOf(0f, 0.45f, 1f), android.graphics.Shader.TileMode.CLAMP,
            )
            canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), paint)
            paint.shader = null
        }
    }

    private fun fit() {
        val f = focus
        val d = drawable
        if (f == null || f.size < 4 || d !is android.graphics.drawable.BitmapDrawable || width == 0 || height == 0 || d.intrinsicWidth <= 0 || d.intrinsicHeight <= 0) {
            if (scaleType == ScaleType.MATRIX) scaleType = ScaleType.CENTER_CROP
            return
        }
        val dw = d.intrinsicWidth.toFloat(); val dh = d.intrinsicHeight.toFloat()
        val vw = width.toFloat(); val vh = height.toFloat()
        val cover = maxOf(vw / dw, vh / dh)
        val window = maxOf(f[2] * dw, f[3] * dh) * 2.6f
        val scale = maxOf(cover, maxOf(vw, vh) / window)
        val tx = (vw / 2 - (f[0] + f[2] / 2) * dw * scale).coerceIn(vw - dw * scale, 0f)
        val ty = (vh / 2 - (f[1] + f[3] / 2) * dh * scale).coerceIn(vh - dh * scale, 0f)
        scaleType = ScaleType.MATRIX
        imageMatrix = android.graphics.Matrix().apply { setScale(scale, scale); postTranslate(tx, ty) }
    }
}

/** The title of a settings card, and the line under it that says what it is for. */
fun Context.cardTitle(s: String) = text(s, 17f, display = true).apply { setPadding(0, 0, 0, dp(6)) }
fun Context.cardNote(s: String) = muted(s, 13f).apply { setPadding(0, 0, 0, dp(8)) }
/** The space between two settings cards. */
fun Context.cardGap() = LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) }

/**
 * The choices of a view, side by side over the whole width, the one in use filled: a tap picks
 * another. It can end with a pictogram that switches something on or off ([onTrailing]).
 */
fun Context.segmented(
    items: List<Pair<String, Boolean>>,
    trailing: Int? = null, trailingOn: Boolean = false, onTrailing: () -> Unit = {},
    onClick: (Int) -> Unit,
) = LinearLayout(this).apply {
    background = shape(col(R.color.panel), 20, col(R.color.line))
    setPadding(dp(3), dp(3), dp(3), dp(3))
    items.forEachIndexed { i, (label, on) ->
        addView(text(label, 13f, if (on) R.color.accent_on else R.color.text, weight = if (on) 600 else 400).apply {
            gravity = android.view.Gravity.CENTER
            setSingleLine()
            setPadding(dp(2), dp(8), dp(2), dp(8))
            background = if (on) shape(col(R.color.accent), 17) else pressable(0, 17)
            setOnClickListener { onClick(i) }
        }, LinearLayout.LayoutParams(0, -2, 1f))
    }
    if (trailing != null) addView(FrameLayout(context).apply {
        background = if (trailingOn) shape(col(R.color.accent), 17) else pressable(0, 17)
        addView(icon(trailing, if (trailingOn) R.color.accent_on else R.color.text, 18).apply { layoutParams = FrameLayout.LayoutParams(dp(18), dp(18), android.view.Gravity.CENTER) })
        setOnClickListener { onTrailing() }
    }, LinearLayout.LayoutParams(dp(46), dp(34)))
}
