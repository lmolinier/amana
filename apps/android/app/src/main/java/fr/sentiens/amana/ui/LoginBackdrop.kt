package fr.sentiens.amana.ui

import fr.sentiens.amana.*
import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.Shader
import android.view.View
import android.view.animation.LinearInterpolator
import kotlin.math.cos
import kotlin.math.sin

/**
 * The slow moving background of the login page: a few large soft blobs of the brand's colours
 * drifting over the page's background. Runs only while the view is on screen.
 */
class LoginBackdrop(context: Context) : View(context) {
    private class Blob(val x: Float, val y: Float, val radius: Float, val color: Int, val speed: Float, val phase: Float)

    private val accent = context.col(R.color.accent)
    private val blobs = listOf(
        Blob(0.15f, 0.18f, 0.62f, accent, 1f, 0f),
        Blob(0.90f, 0.35f, 0.55f, 0xFFF2C46B.toInt(), 0.7f, 2.1f),
        Blob(0.25f, 0.85f, 0.70f, 0xFFD9775A.toInt(), 0.85f, 4.0f),
        Blob(0.85f, 0.95f, 0.45f, accent, 1.2f, 5.3f),
    )
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private var t = 0f
    private val animator = ValueAnimator.ofFloat(0f, (2 * Math.PI).toFloat()).apply {
        duration = 28_000
        repeatCount = ValueAnimator.INFINITE
        interpolator = LinearInterpolator()
        addUpdateListener { t = it.animatedValue as Float; invalidate() }
    }

    override fun onAttachedToWindow() { super.onAttachedToWindow(); animator.start() }
    override fun onDetachedFromWindow() { animator.cancel(); super.onDetachedFromWindow() }

    override fun onDraw(canvas: Canvas) {
        canvas.drawColor(context.col(R.color.bg))
        val w = width.toFloat()
        val h = height.toFloat()
        val base = maxOf(w, h)
        for (b in blobs) {
            val a = t * b.speed + b.phase
            val cx = (b.x + 0.10f * cos(a)) * w
            val cy = (b.y + 0.08f * sin(a * 1.3f)) * h
            val r = b.radius * base * (1f + 0.06f * sin(a * 0.7f))
            val centre = (b.color and 0x00FFFFFF) or (0x66 shl 24)
            val edge = b.color and 0x00FFFFFF
            paint.shader = RadialGradient(cx, cy, r, centre, edge, Shader.TileMode.CLAMP)
            canvas.drawCircle(cx, cy, r, paint)
        }
    }
}
