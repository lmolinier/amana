package fr.sentiens.amana

import android.content.res.ColorStateList
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.concurrent.thread

/**
 * The photo backup at a glance: where the pass that is running is, what waits for the next one,
 * and the history of the passes (what each uploaded, found already there, or could not read).
 */
class SyncScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private val settings = PhotoSettings(ctx)

    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    override val root: View = column

    private val statusTitle = ctx.text("", 17f, display = true)
    private val statusDetail = ctx.muted("", 14f).apply { setPadding(0, ctx.dp(4), 0, 0) }
    private val statusLast = ctx.muted("", 13f).apply { setPadding(0, ctx.dp(4), 0, 0) }
    private val bar = ProgressBar(ctx, null, android.R.attr.progressBarStyleHorizontal).apply {
        max = 1000
        progressTintList = ColorStateList.valueOf(ctx.col(R.color.accent))
        progressBackgroundTintList = ColorStateList.valueOf(ctx.col(R.color.line))
    }
    private val now = ctx.pill("Back up now", true) {
        if (!PhotoSync.hasPermission(ctx)) ctx.requestPermissions(PhotoSync.permissions(), 1)
        else { PhotoSync.apply(ctx); PhotoSync.runNow(ctx); ctx.toast("Started") }
    }

    private val rows = Rows<SyncRun>(::row, ::bind)
    private val list = RecyclerView(ctx).apply {
        layoutManager = LinearLayoutManager(ctx)
        clipToPadding = false
        setPadding(ctx.dp(16), 0, ctx.dp(16), ctx.dp(24))
        adapter = rows
    }
    private val none = ctx.empty(R.drawable.ic_sync, "No backup yet", "The passes that upload photos, and those that meet a problem, are listed here.")
    private val historyHead = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL; setPadding(ctx.dp(20), ctx.dp(16), ctx.dp(12), ctx.dp(4)) }
    private val clear = ctx.pill("Clear") {
        ctx.confirm("Clear the history?", "Only the list is forgotten: the photos stay on the node, and nothing is uploaded twice.", "Clear") {
            SyncLog.clear(ctx); reload()
        }
    }

    /** Files waiting for the next pass: unknown (-2) until counted, -1 without permission. */
    private var pending = -2
    private val listener: () -> Unit = {
        ctx.runOnUiThread {
            drawStatus()
            if (SyncProgress.state == null) { reload(); count() }
        }
    }

    init {
        column.addView(ctx.heading("Backup").apply { setPadding(ctx.dp(20), ctx.dp(18), ctx.dp(20), ctx.dp(8)) })
        column.addView(
            ctx.card(
                statusTitle, statusDetail,
                bar.apply { setPadding(0, ctx.dp(10), 0, 0) },
                statusLast,
                LinearLayout(ctx).apply { setPadding(0, ctx.dp(12), 0, 0); addView(now) },
            ),
            LinearLayout.LayoutParams(-1, -2).apply { leftMargin = ctx.dp(16); rightMargin = ctx.dp(16) },
        )
        historyHead.addView(ctx.text("History", 17f, display = true), LinearLayout.LayoutParams(0, -2, 1f))
        historyHead.addView(clear)
        column.addView(historyHead)
        column.addView(list, LinearLayout.LayoutParams(-1, 0, 1f))
        column.addView(none, LinearLayout.LayoutParams(-1, 0, 1f))
    }

    override fun onShow() {
        SyncProgress.unlisten(listener)
        SyncProgress.listen(listener)
        drawStatus(); reload(); count()
    }

    override fun onHide() { SyncProgress.unlisten(listener) }

    private fun count() {
        thread {
            val n = runCatching { PhotoSync.pending(ctx) }.getOrDefault(-1)
            ctx.runOnUiThread { pending = n; drawStatus() }
        }
    }

    private fun reload() {
        thread {
            val runs = SyncLog.runs(ctx)
            ctx.runOnUiThread {
                rows.items = runs
                list.visibility = if (runs.isEmpty()) View.GONE else View.VISIBLE
                none.visibility = if (runs.isEmpty()) View.VISIBLE else View.GONE
                historyHead.visibility = if (runs.isEmpty()) View.GONE else View.VISIBLE
            }
        }
    }

    private fun drawStatus() {
        val running = SyncProgress.state
        if (running != null) {
            val total = running.total.coerceAtLeast(1)
            statusTitle.text = if (running.total == 0 && running.done == 0) "Looking for new photos…" else "Backing up…"
            statusDetail.text = buildString {
                append("${running.done} of ${running.total}")
                append(" · ${running.uploaded} uploaded · ${size(running.bytes)}")
                if (running.current.isNotEmpty()) append("\n${running.current}")
            }
            bar.visibility = View.VISIBLE
            bar.progress = (1000L * running.done / total).toInt()
            statusLast.text = "${triggerLabel(running.trigger).replaceFirstChar { it.uppercase() }}, ${clock(running.startedAt)}"
            now.visibility = View.GONE
            return
        }
        bar.visibility = View.GONE
        now.visibility = View.VISIBLE
        val ready = settings.enabled && PhotoSync.hasPermission(ctx)
        now.isEnabled = ready || !PhotoSync.hasPermission(ctx)
        when {
            !settings.enabled -> { statusTitle.text = "Backup is off"; statusDetail.text = "Switch it on in Settings, under Photo backup." }
            !PhotoSync.hasPermission(ctx) -> { statusTitle.text = "Photo access needed"; statusDetail.text = "Allow access to photos so that they can be uploaded." }
            settings.lastRun.startsWith("failed") -> {
                statusTitle.text = "The last pass failed"
                statusDetail.text = settings.lastRun.removePrefix("failed: ") + "\nIt is tried again by itself."
            }
            settings.lastRun.startsWith("waiting") -> {
                statusTitle.text = "Waiting for the node"
                statusDetail.text = settings.lastRun.removePrefix("waiting for the node: ") + "\nIt is tried again by itself."
            }
            pending > 0 -> {
                statusTitle.text = "$pending file${if (pending > 1) "s" else ""} waiting"
                statusDetail.text = "They go up on the next pass: as soon as the phone is on " +
                    (if (settings.wifiOnly) "Wi-Fi" else "a network") + " with enough battery."
            }
            pending == 0 -> { statusTitle.text = "Everything is backed up"; statusDetail.text = "New photos are uploaded as they appear." }
            else -> { statusTitle.text = "Backup is on"; statusDetail.text = "" }
        }
        statusDetail.visibility = if (statusDetail.text.isEmpty()) View.GONE else View.VISIBLE
        statusLast.text = if (settings.lastRun.isEmpty()) "No pass yet." else "Last pass: ${settings.lastRun}"
    }

    // --- History rows ---

    private fun row(type: Int): View = LinearLayout(ctx).apply {
        layoutParams = RecyclerView.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8) }
        gravity = Gravity.CENTER_VERTICAL
        setPadding(ctx.dp(12), ctx.dp(10), ctx.dp(12), ctx.dp(10))
        background = ctx.pressable(ctx.col(R.color.panel), 14, ctx.col(R.color.line))
        addView(
            FrameLayout(ctx).apply {
                id = 1
                addView(ImageView(ctx).apply { id = 2 }, FrameLayout.LayoutParams(ctx.dp(22), ctx.dp(22), Gravity.CENTER))
            },
            LinearLayout.LayoutParams(ctx.dp(42), ctx.dp(42)),
        )
        val texts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(12), 0, 0, 0) }
        texts.addView(ctx.text("", 15f, weight = 600).apply { id = 3 })
        texts.addView(ctx.muted("").apply { id = 4 })
        texts.addView(ctx.muted("").apply { id = 6; setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.END })
        addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
    }

    private fun bind(v: View, r: SyncRun) {
        val problem = r.outcome == SyncRun.FAILED || r.outcome == SyncRun.WAITING
        val (icon, tint, soft) = when {
            problem -> Triple(R.drawable.ic_close, R.color.bad, R.color.accent_soft)
            r.outcome == SyncRun.STOPPED || r.skipped > 0 -> Triple(R.drawable.ic_info, R.color.accent, R.color.saffron_soft)
            else -> Triple(R.drawable.ic_check, R.color.ok, R.color.accent_soft)
        }
        v.findViewById<FrameLayout>(1).background = ctx.shape(ctx.col(soft), 12)
        v.findViewById<ImageView>(2).apply { setImageResource(icon); setColorFilter(ctx.col(tint)) }
        v.findViewById<android.widget.TextView>(3).text = summary(r)
        v.findViewById<android.widget.TextView>(4).text = listOfNotNull(
            clock(r.start), triggerLabel(r.trigger), if (r.attempts > 1) null else duration(r.end - r.start),
            if (r.bytes > 0) size(r.bytes) else null,
            if (r.attempts > 1) "${r.attempts} attempts" else null,
        ).joinToString(" · ")
        v.findViewById<android.widget.TextView>(6).apply {
            text = r.message
            setTextColor(ctx.col(R.color.bad))
            visibility = if (problem && r.message.isNotEmpty()) View.VISIBLE else View.GONE
        }
        v.setOnClickListener { details(r) }
    }

    private fun summary(r: SyncRun): String {
        val parts = ArrayList<String>()
        if (r.uploaded > 0) parts += "${r.uploaded} uploaded"
        if (r.present > 0) parts += "${r.present} already there"
        if (r.skipped > 0) parts += "${r.skipped} skipped"
        val counts = parts.joinToString(", ")
        return when (r.outcome) {
            SyncRun.WAITING -> "Waiting for the node" + if (counts.isEmpty()) "" else " · $counts"
            SyncRun.FAILED -> "Failed" + if (counts.isEmpty()) "" else " · $counts"
            SyncRun.STOPPED -> "Stopped" + if (counts.isEmpty()) "" else " · $counts"
            else -> counts.ifEmpty { "Nothing to upload" }
        }
    }

    private fun details(r: SyncRun) {
        val text = buildString {
            append(summary(r)).append('\n')
            append(clock(r.start)).append(" – ").append(clock(r.end)).append(" · ").append(triggerLabel(r.trigger)).append('\n')
            if (r.message.isNotEmpty()) append('\n').append(r.message).append('\n')
            if (r.files.isNotEmpty()) append('\n')
            r.files.forEach { f ->
                when (f.status) {
                    SyncFile.UPLOADED -> append("↑ ${f.name} (${size(f.size)})\n")
                    SyncFile.SKIPPED -> append("– ${f.name}: ${f.detail}\n")
                    else -> append("✗ ${f.name}: ${f.detail}\n")
                }
            }
            if (r.filesCut > 0) append("… and ${r.filesCut} more\n")
        }.trim()
        android.app.AlertDialog.Builder(ctx, R.style.Theme_Amana_Dialog)
            .setTitle("Backup pass").setMessage(text).setPositiveButton("Close", null).show()
    }

    private fun clock(ms: Long) = SimpleDateFormat("d MMM HH:mm", Locale.getDefault()).format(Date(ms))

    private fun duration(ms: Long): String {
        val s = (ms / 1000).coerceAtLeast(0)
        return if (s < 60) "${s} s" else "${s / 60} min ${s % 60} s"
    }

    private fun triggerLabel(t: String) = when (t) {
        PhotoSync.MANUAL -> "started by you"
        PhotoSync.NEW_PHOTOS -> "new photos"
        else -> "scheduled"
    }
}
