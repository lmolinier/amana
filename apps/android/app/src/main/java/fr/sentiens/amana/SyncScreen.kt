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

    private val badgeIcon = ImageView(ctx)
    private val badge = FrameLayout(ctx).apply { addView(badgeIcon, FrameLayout.LayoutParams(ctx.dp(26), ctx.dp(26), Gravity.CENTER)) }
    private val statusTitle = ctx.text("", 19f, display = true)
    private val statusDetail = ctx.muted("", 14f)
    private val bar = ProgressBar(ctx, null, android.R.attr.progressBarStyleHorizontal).apply {
        max = 1000
        progressTintList = ColorStateList.valueOf(ctx.col(R.color.accent))
        progressBackgroundTintList = ColorStateList.valueOf(ctx.col(R.color.line))
    }
    private val barText = ctx.muted("", 13f).apply { setPadding(0, ctx.dp(6), 0, 0) }
    private val statusCurrent = ctx.muted("", 12f).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.MIDDLE }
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

    /** What the phone and the system say, counted off the main thread. */
    private class Snapshot(val total: Int, val pending: Int, val blocker: String?, val next: Long)
    private var snapshot: Snapshot? = null
    private val listener: () -> Unit = {
        ctx.runOnUiThread {
            drawStatus()
            if (SyncProgress.state == null) { reload(); count() }
        }
    }

    init {
        column.addView(ctx.heading("Backup").apply { setPadding(ctx.dp(20), ctx.dp(18), ctx.dp(20), ctx.dp(8)) })
        val head = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        head.addView(badge, LinearLayout.LayoutParams(ctx.dp(52), ctx.dp(52)))
        head.addView(
            LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; addView(statusTitle); addView(statusDetail) },
            LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(14) },
        )
        column.addView(
            ctx.card(
                head,
                bar.apply { setPadding(0, ctx.dp(14), 0, 0) },
                barText,
                statusCurrent,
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
            val counts = runCatching { PhotoSync.counts(ctx) }.getOrNull()
            val snap = Snapshot(counts?.first ?: -1, counts?.second ?: -1, PhotoSync.blocker(ctx), PhotoSync.nextScheduled(ctx))
            ctx.runOnUiThread { snapshot = snap; drawStatus() }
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

    /** One look: a colour, one sentence, one bar. */
    private fun show(icon: Int, tint: Int, soft: Int, title: String, detail: String) {
        badge.background = ctx.shape(ctx.col(soft), 26)
        badgeIcon.setImageResource(icon)
        badgeIcon.setColorFilter(ctx.col(tint))
        statusTitle.text = title
        statusDetail.text = detail
        statusDetail.visibility = if (detail.isEmpty()) View.GONE else View.VISIBLE
    }

    private fun drawStatus() {
        val running = SyncProgress.state
        if (running != null) {
            show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft,
                if (running.total == 0 && running.done == 0) "Looking for new photos…" else "Backing up…",
                if (running.total == 0) "" else "${running.done} of ${running.total} · ${size(running.bytes)} sent")
            bar.visibility = View.VISIBLE
            bar.progress = (1000L * running.done / running.total.coerceAtLeast(1)).toInt()
            barText.text = "${triggerLabel(running.trigger).replaceFirstChar { it.uppercase() }}, ${clock(running.startedAt)}"
            statusCurrent.text = running.current
            statusCurrent.visibility = if (running.current.isEmpty()) View.GONE else View.VISIBLE
            now.visibility = View.GONE
            return
        }
        statusCurrent.visibility = View.GONE
        now.visibility = View.VISIBLE
        val snap = snapshot
        val allowed = PhotoSync.hasPermission(ctx)
        // The bar is the share of the phone's photos that is on the node.
        val total = snap?.total ?: -1
        val pending = snap?.pending ?: -1
        if (allowed && total > 0 && pending >= 0) {
            val saved = (total - pending).coerceAtLeast(0)
            bar.visibility = View.VISIBLE
            bar.progress = (1000L * saved / total).toInt()
            barText.text = "$saved of $total photos and videos backed up"
            barText.visibility = View.VISIBLE
        } else { bar.visibility = View.GONE; barText.visibility = View.GONE }
        val last = settings.lastRun
        val next = snap?.next ?: 0L
        val soon = if (next > System.currentTimeMillis()) "Next pass around ${SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(next))}." else "Next pass within the hour."
        when {
            !settings.enabled -> show(R.drawable.ic_info, R.color.muted, R.color.panel2, "Backup is off", "Switch it on in Settings, under Photo backup.")
            !allowed -> show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft, "Photo access needed", "Allow access to photos so that they can be backed up.")
            last.startsWith("failed") -> show(R.drawable.ic_close, R.color.bad, R.color.accent_soft, "Last pass failed",
                last.removePrefix("failed: ") + "\nIt is tried again by itself.")
            last.startsWith("waiting") -> show(R.drawable.ic_close, R.color.bad, R.color.accent_soft, "Cannot reach the node",
                "It is tried again by itself.")
            pending > 0 && snap?.blocker != null -> show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft,
                "Waiting for ${snap.blocker}", "$pending file${if (pending > 1) "s" else ""} to back up.")
            pending > 0 -> show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft,
                "$pending file${if (pending > 1) "s" else ""} to back up", soon)
            pending == 0 -> show(R.drawable.ic_check, R.color.ok, R.color.accent_soft, "Up to date",
                if (last.isEmpty()) "New photos are backed up as they appear." else "Last pass $last")
            else -> show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft, "Backup is on", "")
        }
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
