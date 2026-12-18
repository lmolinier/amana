package fr.sentiens.amana.backup

import fr.sentiens.amana.core.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.os.Handler
import android.os.Looper
import android.content.res.ColorStateList
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.ProgressBar
import android.widget.LinearLayout
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.IndexDto
import uniffi.amana_ffi.JobsDto

/**
 * What the node is doing in the background (thumbnails, indexes), and the means to pause it. The
 * administrator's account sees and controls the whole daemon; the others see their own work and
 * cannot pause it (the node refuses).
 */
class JobsCard(private val ctx: MainActivity) {
    private val list = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val buttons = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val status = ctx.muted("", 13f)
    private val handler = Handler(Looper.getMainLooper())
    private var shown = false
    private var view: JobsDto? = null
    /** Where each index stands per space; empty for a node that does not tell. */
    private var indexes: List<IndexDto> = emptyList()

    val root: View = ctx.card(
        ctx.cardTitle(ctx.s(R.string.jobs_title)),
        ctx.cardNote(ctx.s(R.string.jobs_note)),
        status,
        list,
        buttons.apply { setPadding(0, ctx.dp(10), 0, 0) },
    )

    /** Which showing of the card a call belongs to: the answer of an earlier one starts nothing. */
    private var generation = 0

    fun start() { shown = true; generation++; handler.removeCallbacksAndMessages(null); poll() }
    fun stop() { shown = false; generation++; handler.removeCallbacksAndMessages(null) }

    private fun poll() {
        if (!shown) return
        val mine = generation
        Node.async(ctx, { c -> c.jobs() to runCatching { c.indexStatus() }.getOrDefault(emptyList()) }) { r ->
            if (mine != generation) return@async
            r.onSuccess { (jobs, stats) -> indexes = stats; draw(jobs) }.onFailure { status.text = Node.message(it) }
            next()
        }
    }

    private fun next() {
        if (!shown) return
        val busy = view?.jobs?.any { it.state == "running" } == true
        handler.postDelayed({ poll() }, if (busy) 2_000L else 8_000L)
    }

    private fun act(call: (AmanaClient) -> JobsDto) =
        Node.async(ctx, call) { r -> r.onSuccess { draw(it) }.onFailure { ctx.toast(Node.message(it)) } }

    private fun kindIcon(kind: String) = when (kind) {
        "thumbnails" -> R.drawable.ic_image
        "places" -> R.drawable.ic_pin
        "facts" -> R.drawable.ic_calendar
        "geo" -> R.drawable.ic_public
        else -> R.drawable.ic_settings
    }

    private fun kindName(kind: String) = when (kind) {
        "thumbnails" -> ctx.s(R.string.jobs_kind_thumbnails)
        "places" -> ctx.s(R.string.jobs_kind_places)
        "facts" -> ctx.s(R.string.jobs_kind_facts)
        "geo" -> ctx.s(R.string.jobs_kind_geo)
        else -> kind
    }

    /** A round pictogram on a soft background. */
    private fun badge(res: Int, tint: Int, back: Int, size: Int = 40) = FrameLayout(ctx).apply {
        background = ctx.shape(ctx.col(back), size / 2)
        addView(ctx.icon(res, tint).apply { layoutParams = FrameLayout.LayoutParams(ctx.dp(size * 11 / 20), ctx.dp(size * 11 / 20), Gravity.CENTER) })
        layoutParams = LinearLayout.LayoutParams(ctx.dp(size), ctx.dp(size))
    }

    private fun bar(done: Long, total: Long, paused: Boolean) = ProgressBar(ctx, null, android.R.attr.progressBarStyleHorizontal).apply {
        max = 1000
        progress = if (total > 0) (done * 1000 / total).toInt().coerceIn(0, 1000) else 0
        progressTintList = ColorStateList.valueOf(ctx.col(if (paused) R.color.muted else R.color.accent))
        progressBackgroundTintList = ColorStateList.valueOf(ctx.col(R.color.line))
    }

    private fun draw(v: JobsDto) {
        view = v
        status.text = when {
            v.pausedAll -> ctx.s(R.string.jobs_all_paused)
            v.jobs.isEmpty() -> ctx.s(R.string.jobs_none)
            else -> ""
        }
        status.visibility = if (status.text.isEmpty()) View.GONE else View.VISIBLE
        list.removeAllViews()
        buttons.removeAllViews()
        val paused = { k: String -> v.pausedAll || k in v.paused }
        v.jobs.groupBy { it.kind }.toSortedMap().forEach { (kind, jobs) ->
            val stopped = paused(kind)
            val running = jobs.any { it.state == "running" }
            val failed = jobs.any { it.state == "failed" }
            // The kind: its pictogram, its name, and the button that pauses or resumes it.
            list.addView(LinearLayout(ctx).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(0, ctx.dp(10), 0, ctx.dp(2))
                addView(badge(kindIcon(kind), if (stopped) R.color.muted else R.color.accent, if (stopped) R.color.panel2 else R.color.accent_soft))
                addView(LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(ctx.text(kindName(kind), 15f))
                    addView(ctx.muted(
                        ctx.s(when { stopped -> R.string.jobs_state_paused; failed -> R.string.jobs_state_failed; running -> R.string.jobs_state_running; else -> R.string.jobs_idle }),
                        12f,
                    ))
                }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(12) })
                addView(
                    ImageView(ctx).apply {
                        setImageResource(if (stopped) R.drawable.ic_play else R.drawable.ic_pause)
                        scaleType = ImageView.ScaleType.CENTER_INSIDE
                        setPadding(ctx.dp(10), ctx.dp(10), ctx.dp(10), ctx.dp(10))
                        background = ctx.shape(ctx.col(if (stopped) R.color.accent else R.color.panel2), 20)
                        setColorFilter(ctx.col(if (stopped) R.color.accent_on else R.color.text))
                        isEnabled = !(stopped && v.pausedAll)
                        alpha = if (isEnabled) 1f else 0.4f
                        contentDescription = ctx.s(if (stopped) R.string.jobs_resume else R.string.jobs_pause, kindName(kind))
                        setOnClickListener { act { c -> if (stopped) c.jobsResume(kind) else c.jobsPause(kind) } }
                    },
                    LinearLayout.LayoutParams(ctx.dp(40), ctx.dp(40)),
                )
            })
            // One line per space: its state as a pictogram, and a bar while there is work.
            jobs.sortedBy { it.space }.forEach { j ->
                val (res, tint) = when (j.state) {
                    "running" -> R.drawable.ic_sync to R.color.accent
                    "paused" -> R.drawable.ic_pause to R.color.muted
                    "failed" -> R.drawable.ic_warning to R.color.bad
                    else -> R.drawable.ic_check to R.color.ok
                }
                list.addView(LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL
                    setPadding(ctx.dp(52), ctx.dp(4), 0, ctx.dp(2))
                    addView(LinearLayout(ctx).apply {
                        orientation = LinearLayout.HORIZONTAL
                        gravity = Gravity.CENTER_VERTICAL
                        addView(ctx.icon(res, tint, 16))
                        addView(ctx.text(j.space, 13f), LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(8) })
                        val detail = when (j.state) {
                            "running", "paused" -> "${j.done} / ${j.total}"
                            "failed" -> j.error ?: "?"
                            else -> if (j.failed > 0u) ctx.s(R.string.jobs_left, j.failed.toLong()) else ""
                        }
                        addView(ctx.muted(detail, 12f))
                    })
                    if (j.state == "running" || j.state == "paused") {
                        addView(bar(j.done.toLong(), j.total.toLong(), j.state == "paused"), LinearLayout.LayoutParams(-1, ctx.dp(6)).apply { topMargin = ctx.dp(4) })
                    }
                    // Where the index stands: pictures done, and how many of them say something.
                    indexes.firstOrNull { it.kind == kind && it.space == j.space && it.account == j.account }?.let { s ->
                        if (!s.enabled) addView(ctx.muted(ctx.s(R.string.jobs_index_off), 12f))
                        else {
                            addView(ctx.muted(ctx.s(R.string.jobs_index_detail, s.done.toLong(), s.pictures.toLong(), s.withData.toLong()), 12f))
                            if (j.state != "running" && j.state != "paused") {
                                addView(bar(s.done.toLong(), s.pictures.toLong(), false), LinearLayout.LayoutParams(-1, ctx.dp(6)).apply { topMargin = ctx.dp(4) })
                            }
                        }
                    }
                })
            }
        }
        val any = v.pausedAll || v.paused.isNotEmpty()
        // Two actions side by side: build now (looks for the work that is waiting, without waiting for
        // the next change) and pause; the rebuilds, rarer and heavier, are behind one more button.
        val row = LinearLayout(ctx).apply { orientation = LinearLayout.HORIZONTAL }
        row.addView(ctx.pill(ctx.s(R.string.jobs_run), true) { act { c -> c.jobsRun() } }, LinearLayout.LayoutParams(0, -2, 1f))
        if (v.jobs.isNotEmpty()) row.addView(
            ctx.pill(ctx.s(if (any) R.string.jobs_resume_all else R.string.jobs_pause_all), any) { act { c -> if (any) c.jobsResume(null) else c.jobsPause(null) } },
            LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ctx.dp(8) },
        )
        buttons.addView(row, LinearLayout.LayoutParams(-1, -2))
        val kinds = indexes.filter { it.enabled }.map { it.kind }.distinct().sorted()
        if (kinds.isNotEmpty()) buttons.addView(
            ctx.pill(ctx.s(R.string.jobs_rebuild_menu), false) {
                ctx.menu(ctx.s(R.string.jobs_rebuild_menu), kinds.map { kind ->
                    ctx.s(R.string.jobs_rebuild, kindName(kind)) to {
                        ctx.confirm(ctx.s(R.string.jobs_rebuild_title, kindName(kind)), ctx.s(R.string.jobs_rebuild_message), ctx.s(R.string.jobs_rebuild_go)) {
                            act { c -> c.jobsRebuild(kind) }
                        }
                    }
                })
            },
            LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8) },
        )
    }
}
