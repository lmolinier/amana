package fr.sentiens.amana

import android.content.res.ColorStateList
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.concurrent.thread

/**
 * The whole of the photo backup on one page, in the order people look for it: how it is doing
 * (one sentence, one bar, the one thing to do about it), then what it does (on or off, where to,
 * mobile data, videos), then what it did (the recent passes).
 */
class BackupScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private val settings = PhotoSettings(ctx)

    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    private val main = ScrollView(ctx).apply { addView(column) }
    /** The settings have a page of their own, opened from the gear on the progress. */
    private val configColumn = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    private val configPage = ScrollView(ctx).apply { addView(configColumn); visibility = View.GONE }
    override val root: View = FrameLayout(ctx).apply { addView(main); addView(configPage) }

    private fun showConfig(open: Boolean) {
        configPage.visibility = if (open) View.VISIBLE else View.GONE
        main.visibility = if (open) View.GONE else View.VISIBLE
        if (open) configPage.scrollTo(0, 0)
        drawStatus()
    }

    override fun onBack(): Boolean {
        if (configPage.visibility != View.VISIBLE) return false
        showConfig(false)
        return true
    }

    // --- How it is doing ---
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
    private val statusCurrent = ctx.muted("", 12f).apply { maxLines = 4; ellipsize = android.text.TextUtils.TruncateAt.MIDDLE }
    /** The link with the node, always visible: a dot (green when it works), the path and the round trip. */
    private val connection = ctx.muted("Checking the connection…", 13f).apply { setPadding(0, ctx.dp(12), 0, 0) }
    /** Pauses the backup, or resumes it when it is paused: right on the progress. */
    private val pauseButton = ImageView(ctx).apply {
        scaleType = ImageView.ScaleType.CENTER_INSIDE
        setPadding(ctx.dp(8), ctx.dp(8), ctx.dp(8), ctx.dp(8))
        background = ctx.shape(ctx.col(R.color.panel2), 20)
        setColorFilter(ctx.col(R.color.text))
        visibility = View.GONE
    }
    /** Opens and closes the settings card, which stays out of the way. */
    private val configButton = ImageView(ctx).apply {
        scaleType = ImageView.ScaleType.CENTER_INSIDE
        setPadding(ctx.dp(8), ctx.dp(8), ctx.dp(8), ctx.dp(8))
        setImageResource(R.drawable.ic_settings)
        setColorFilter(ctx.col(R.color.text))
        contentDescription = "Backup settings"
    }
    private val actions = LinearLayout(ctx).apply { setPadding(0, ctx.dp(14), 0, 0) }

    // --- What it does ---
    private val enabled = Switch(ctx).apply { text = "Back up photos and videos"; setTextColor(ctx.col(R.color.text)); textSize = 15f }
    private val destination = ctx.muted("", 14f)
    private val mobileNote = ctx.muted("", 13f).apply { setPadding(0, 0, 0, ctx.dp(8)) }
    private val mobile = Switch(ctx).apply { text = "Use mobile data"; setTextColor(ctx.col(R.color.text)); textSize = 15f }
    private val videos = Switch(ctx).apply { text = "Include videos"; setTextColor(ctx.col(R.color.text)); textSize = 15f }
    private var loading = false

    // --- What is there ---
    private val recent = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val recentCard = ctx.card()
    private var recentGeneration = 0

    // --- What it did ---
    private val history = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val historyCard = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private var showAll = false
    /** The newest pass that uploaded something, for the speed shown when all is done. */
    private var lastUpload: SyncRun? = null

    /** What the phone and the system say, counted off the main thread. */
    private class Snapshot(val total: Int, val pending: Int, val blocker: String?, val next: Long)
    private var snapshot: Snapshot? = null
    private val listener: () -> Unit = {
        ctx.runOnUiThread {
            drawStatus()
            SyncProgress.state?.let { drawLately(it.lately) }
            if (SyncProgress.state == null) { drawHistory(); count(); probe(); drawRecent() }
        }
    }

    private fun gap() = LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(12) }
    private fun title(s: String) = ctx.text(s, 17f, display = true).apply { setPadding(0, 0, 0, ctx.dp(6)) }
    private fun note(s: String) = ctx.muted(s, 13f).apply { setPadding(0, 0, 0, ctx.dp(8)) }
    private fun divider() = View(ctx).apply { setBackgroundColor(ctx.col(R.color.line)); layoutParams = LinearLayout.LayoutParams(-1, ctx.dp(1)) }
    private fun row(vararg views: View) = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL; views.forEach { addView(it) } }

    init {
        column.addView(ctx.heading("Backup").apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) })

        // The status card.
        val head = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        head.addView(badge, LinearLayout.LayoutParams(ctx.dp(52), ctx.dp(52)))
        // The title shares its line with the two icon buttons; the detail below has the whole width.
        val titleRow = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        titleRow.addView(statusTitle, LinearLayout.LayoutParams(0, -2, 1f))
        titleRow.addView(configButton, LinearLayout.LayoutParams(ctx.dp(40), ctx.dp(40)).apply { leftMargin = ctx.dp(8) })
        titleRow.addView(pauseButton, LinearLayout.LayoutParams(ctx.dp(40), ctx.dp(40)).apply { leftMargin = ctx.dp(8) })
        head.addView(
            LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; addView(titleRow); addView(statusDetail) },
            LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(14) },
        )
        configButton.background = ctx.shape(ctx.col(R.color.panel2), 20)
        configButton.setOnClickListener { showConfig(true) }
        column.addView(ctx.card(head, bar.apply { setPadding(0, ctx.dp(14), 0, 0) }, barText, statusCurrent, connection, actions), gap())

        connection.setOnClickListener { probe() }

        // The settings card.
        val spaceRow = row(
            LinearLayout(ctx).apply {
                orientation = LinearLayout.VERTICAL
                addView(ctx.text("Back up to", 15f))
                addView(destination)
            }.also { it.layoutParams = LinearLayout.LayoutParams(0, -2, 1f) },
            ctx.pill("Change") { chooseSpace() },
        ).apply { setPadding(0, ctx.dp(12), 0, ctx.dp(12)) }
        enabled.setOnCheckedChangeListener { _, on ->
            if (loading) return@setOnCheckedChangeListener
            if (on && !PhotoSync.hasPermission(ctx)) ctx.requestPermissions(PhotoSync.permissions(), 1)
            settings.enabled = on
            PhotoSync.apply(ctx)
            if (on && PhotoSync.hasPermission(ctx)) PhotoSync.runNow(ctx)
            drawStatus()
        }
        mobile.setOnCheckedChangeListener { _, on ->
            mobileNote.text = if (on) "Photos also back up over mobile data." else "Photos wait for Wi-Fi."
            if (!loading) { settings.wifiOnly = !on; PhotoSync.apply(ctx); count() }
        }
        videos.setOnCheckedChangeListener { _, on -> if (!loading) { settings.videos = on; PhotoSync.apply(ctx); count() } }
        configColumn.addView(
            row(
                ctx.iconButton(R.drawable.ic_back) { showConfig(false) }.also { it.layoutParams = LinearLayout.LayoutParams(ctx.dp(36), ctx.dp(36)) },
                ctx.heading("Backup settings").apply { setPadding(ctx.dp(10), 0, 0, 0) },
            ).apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) },
        )
        configColumn.addView(ctx.card(
            enabled.apply { setPadding(0, ctx.dp(4), 0, ctx.dp(8)) },
            divider(), spaceRow, divider(),
            mobile.apply { setPadding(0, ctx.dp(12), 0, ctx.dp(4)) },
            mobileNote,
            divider(),
            videos.apply { setPadding(0, ctx.dp(12), 0, ctx.dp(4)) },
        ), gap())

        // The files that are on the node.
        recentCard.addView(title("Recently backed up"))
        recentCard.addView(recent)
        recentCard.visibility = View.GONE
        column.addView(recentCard, gap())

        // The recent passes.
        val clear = ctx.pill("Clear") {
            ctx.confirm("Clear the history?", "Only the list is forgotten: the photos stay on the node, and nothing is uploaded twice.", "Clear") {
                SyncLog.clear(ctx); drawHistory()
            }
        }
        historyCard.addView(
            row(ctx.text("Recent activity", 17f, display = true).also { it.layoutParams = LinearLayout.LayoutParams(0, -2, 1f) }, clear)
                .apply { setPadding(0, 0, 0, ctx.dp(6)) },
        )
        historyCard.addView(history)
        column.addView(ctx.card(historyCard), gap())
    }

    override fun onShow() {
        shown = true
        probe()
        SyncProgress.unlisten(listener)
        SyncProgress.listen(listener)
        loading = true
        enabled.isChecked = settings.enabled
        mobile.isChecked = !settings.wifiOnly
        mobileNote.text = if (mobile.isChecked) "Photos also back up over mobile data." else "Photos wait for Wi-Fi."
        videos.isChecked = settings.videos
        loading = false
        destination.text = "Space “${settings.space}”"
        drawStatus(); drawHistory(); count(); drawRecent()
    }

    /** The newest pictures of the space on the node: a thumbnail, the name and the date. */
    private var latelyShown = 0L

    /** While a pass runs, the files it has just sent, as they go: the node's own list comes at the end. */
    private fun drawLately(sent: List<SyncProgress.Sent>) {
        val newest = sent.firstOrNull()?.at ?: return
        if (newest == latelyShown) return
        latelyShown = newest
        recentGeneration++ // a listing of the node that is on its way is older than this
        recent.removeAllViews()
        recentCard.visibility = View.VISIBLE
        val list = sent.map { Photo(it.path, it.size, it.at / 1000, "") }
        list.forEachIndexed { i, p -> recent.addView(recentRow(settings.space, list, i, live = true)) }
    }

    private fun drawRecent() {
        latelyShown = 0
        if (Config.loadTicket(ctx) == null) return
        val space = settings.space
        val mine = ++recentGeneration
        Node.async(ctx, { c -> Library.photos(c, space).sortedByDescending { it.modified }.take(6) }) { r ->
            if (mine != recentGeneration) return@async
            r.onSuccess { list ->
                recent.removeAllViews()
                recentCard.visibility = if (list.isEmpty()) View.GONE else View.VISIBLE
                list.forEachIndexed { i, p -> recent.addView(recentRow(space, list, i)) }
            }
        }
    }

    private fun recentRow(space: String, list: List<Photo>, i: Int, live: Boolean = false): View {
        val p = list[i]
        val thumb = ImageView(ctx).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            background = ctx.shape(ctx.col(R.color.panel2), 10)
            clipToOutline = true; outlineProvider = android.view.ViewOutlineProvider.BACKGROUND
        }
        val placeholder = ctx.getDrawable(R.drawable.ic_image)?.also { it.setTint(ctx.col(R.color.line)) }
        thumb.setImageDrawable(placeholder)
        // The phone's own thumbnail first: the node makes its own later.
        LocalThumbs.load(ctx, p.name, p.size, thumb) { if (!live) Thumbs.load(ctx, space, p.stem, thumb, placeholder) }
        val texts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(12), 0, 0, 0) }
        texts.addView(ctx.text(p.name, 15f, weight = 600).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.MIDDLE })
        texts.addView(ctx.muted(listOf(
            SimpleDateFormat("d MMM yyyy, HH:mm", Locale.getDefault()).format(Date(p.modified * 1000)), size(p.size),
        ).joinToString(" · ")))
        return LinearLayout(ctx).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, ctx.dp(6), 0, ctx.dp(6))
            addView(thumb, LinearLayout.LayoutParams(ctx.dp(56), ctx.dp(56)))
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            if (!live) setOnClickListener { Viewer(ctx, space, list, i).show() }
        }
    }

    override fun onHide() {
        shown = false
        SyncProgress.unlisten(listener)
        handler.removeCallbacks(refresh)
    }

    // --- The link with the node ---

    private val handler = android.os.Handler(android.os.Looper.getMainLooper())
    private val refresh = Runnable { probe() }
    private var probing = false

    /** Reaches the node and reads the path of the connection: where it goes, and how fast it answers. */
    private fun probe() {
        handler.removeCallbacks(refresh)
        if (probing) return
        if (Config.loadTicket(ctx) == null) { connection.visibility = View.GONE; return }
        probing = true
        Node.async(ctx, { c -> val t = System.nanoTime(); c.spaces(); (System.nanoTime() - t) / 1_000_000 to c.paths() }) { r ->
            probing = false
            r.onSuccess { (ms, paths) ->
                val used = paths.firstOrNull { it.selected } ?: paths.firstOrNull()
                val way = when (used?.kind) { "relay" -> "through the relay"; "direct" -> "direct"; else -> "" }
                val rtt = used?.rttMs?.takeIf { it > 0uL }?.toLong() ?: ms
                dot(R.color.ok, "Connected to your node" + listOf(way, "$rtt ms").filter { it.isNotEmpty() }.joinToString(" · ", " · "))
            }.onFailure {
                dot(R.color.bad, "Cannot reach your node: " + BackupText.explain(Node.message(it), settings.space))
            }
            // Looked at again while the page is open.
            if (shown) handler.postDelayed(refresh, 20_000)
        }
    }

    private fun dot(color: Int, text: String) {
        val s = android.text.SpannableString("●  $text")
        s.setSpan(android.text.style.ForegroundColorSpan(ctx.col(color)), 0, 1, 0)
        connection.text = s
        connection.visibility = View.VISIBLE
    }

    private var shown = false

    /** After the permission dialog. */
    fun permissionAnswered() {
        if (PhotoSync.hasPermission(ctx)) { PhotoSync.apply(ctx); if (settings.enabled) PhotoSync.runNow(ctx) }
        drawStatus(); count()
    }

    private fun chooseSpace() {
        Node.async(ctx, { it.spaces() }) { r ->
            r.onSuccess { spaces ->
                val mine = spaces.filter { it.owned }.map { it.name }
                if (mine.isEmpty()) { ctx.toast("No space of yours on the node yet."); return@onSuccess }
                ctx.menu("Back up to", mine.map { name ->
                    (if (name == settings.space) "$name  ✓" else name) to {
                        settings.space = name
                        destination.text = "Space “$name”"
                        drawStatus()
                    }
                })
            }.onFailure { ctx.toast(BackupText.explain(Node.message(it), settings.space)) }
        }
    }

    private fun count() {
        thread {
            val counts = runCatching { PhotoSync.counts(ctx) }.getOrNull()
            val snap = Snapshot(counts?.first ?: -1, counts?.second ?: -1, PhotoSync.blocker(ctx), PhotoSync.nextScheduled(ctx))
            ctx.runOnUiThread { snapshot = snap; drawStatus() }
        }
    }

    // --- Status ---

    private fun show(icon: Int, tint: Int, soft: Int, title: String, detail: String) {
        badge.background = ctx.shape(ctx.col(soft), 26)
        badgeIcon.setImageResource(icon)
        badgeIcon.setColorFilter(ctx.col(tint))
        statusTitle.text = title
        statusDetail.text = detail
        statusDetail.visibility = if (detail.isEmpty()) View.GONE else View.VISIBLE
    }

    private fun buttons(vararg b: Pair<String, () -> Unit>) {
        actions.removeAllViews()
        b.forEachIndexed { i, (label, action) ->
            actions.addView(ctx.pill(label, i == 0) { action() }, LinearLayout.LayoutParams(-2, -2).apply { if (i > 0) leftMargin = ctx.dp(8) })
        }
        actions.visibility = if (b.isEmpty()) View.GONE else View.VISIBLE
    }

    private fun startNow(anyNetwork: Boolean = false) {
        if (!PhotoSync.hasPermission(ctx)) { ctx.requestPermissions(PhotoSync.permissions(), 1); return }
        PhotoSync.apply(ctx)
        PhotoSync.runNow(ctx, anyNetwork)
        ctx.toast("Backup started")
    }

    private fun drawStatus() {
        statusCurrent.visibility = View.GONE
        val running = SyncProgress.state
        if (running != null) {
            show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft,
                when {
                    running.stage == SyncProgress.State.CONNECTING -> "Connecting to your node…"
                    running.stage == SyncProgress.State.LISTING -> "Looking for new photos…"
                    running.total == 0 -> "Nothing new to back up"
                    else -> "Backing up…"
                },
                if (running.stage != SyncProgress.State.UPLOADING || running.total == 0) "" else listOf("${running.done} of ${running.total}", "${size(running.bytes)} sent", if (running.speed > 0) BackupText.rate(running.speed) else "").filter { it.isNotEmpty() }.joinToString(" · "))
            bar.visibility = if (running.stage == SyncProgress.State.UPLOADING && running.total > 0) View.VISIBLE else View.GONE
            bar.progress = (1000L * running.done / running.total.coerceAtLeast(1)).toInt()
            barText.visibility = View.GONE
            val shown = running.active.ifEmpty { listOfNotNull(running.current.takeIf { it.isNotEmpty() }) }
            statusCurrent.text = shown.joinToString("\n")
            statusCurrent.visibility = if (shown.isEmpty()) View.GONE else View.VISIBLE
            buttons()
            updatePause()
            return
        }
        val snap = snapshot
        val allowed = PhotoSync.hasPermission(ctx)
        val total = snap?.total ?: -1
        val pending = snap?.pending ?: -1
        val saved = if (total > 0 && pending >= 0) (total - pending).coerceAtLeast(0) else -1
        // The bar is the share of the phone's photos that is on the node.
        if (settings.enabled && allowed && saved >= 0) {
            bar.visibility = View.VISIBLE
            bar.progress = (1000L * saved / total).toInt()
            barText.text = "$saved of $total photos and videos backed up"
            barText.visibility = View.VISIBLE
        } else { bar.visibility = View.GONE; barText.visibility = View.GONE }

        val last = settings.last
        val leftText = if (pending > 0) "${BackupText.files(pending)} left to back up. " else ""
        when {
            Config.loadTicket(ctx) == null -> {
                show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft, "Not connected to a node", "Connect this phone to your node first.")
                buttons("Open Settings" to { act.show(MainActivity.SETTINGS) })
            }
            !settings.enabled -> {
                show(R.drawable.ic_info, R.color.muted, R.color.panel2, "Backup is off",
                    "Turn it on to keep the photos and videos of this phone safe on your node.")
                buttons("Turn on backup" to { enabled.isChecked = true })
            }
            !allowed -> {
                show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft, "Allow access to your photos",
                    "Amana can only back up what it is allowed to see.")
                buttons("Allow access" to { ctx.requestPermissions(PhotoSync.permissions(), 1) })
            }
            settings.paused -> {
                val until = settings.pausedUntil
                show(R.drawable.ic_info, R.color.muted, R.color.panel2, "Backup paused",
                    (if (until == Long.MAX_VALUE) "Nothing is sent until you resume it. " else "Resumes ${untilText(until)}. ") + leftText.trim())
                buttons()
            }
            last != null && (last.outcome == SyncRun.WAITING || last.outcome == SyncRun.FAILED) && System.currentTimeMillis() - last.at < 6 * 3600_000L -> {
                val why = BackupText.explain(last.message, settings.space)
                show(R.drawable.ic_close, R.color.bad, R.color.accent_soft,
                    if (last.outcome == SyncRun.WAITING) "Cannot reach your node" else "Backup stopped on a problem",
                    "$why\n${leftText}Tried ${BackupText.when_(last.at)}; it is tried again by itself.")
                buttons("Try again" to { startNow() }, "Details" to { SyncLog.runs(ctx).firstOrNull()?.let { details(it) } ?: ctx.toast("Nothing to show") })
            }
            pending > 0 && snap?.blocker != null -> {
                show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft, "Waiting for ${snap.blocker}",
                    "${leftText}They will be backed up as soon as the phone has ${snap.blocker}.")
                if (snap.blocker == "Wi-Fi") buttons("Use mobile data this time" to { startNow(anyNetwork = true) })
                else buttons()
            }
            pending > 0 -> {
                val next = snap?.next ?: 0L
                val soon = if (next > System.currentTimeMillis()) "Next pass around ${SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(next))}." else "Next pass within the hour."
                show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft, "${BackupText.files(pending)} to back up", soon)
                buttons("Back up now" to { startNow() })
            }
            pending == 0 -> {
                val when_ = settings.lastGood.takeIf { it > 0 }?.let { "Last backup ${BackupText.when_(it)}." } ?: "New photos are backed up as they appear."
                show(R.drawable.ic_check, R.color.ok, R.color.ok_soft, "Backup complete",
                    "All photos and videos of this phone are on “${settings.space}”. $when_" + (lastUpload?.takeIf { it.end - it.start >= 2000 }?.let {
                        "\nLast upload: ${BackupText.files(it.uploaded)}, ${size(it.bytes)}, ${BackupText.rate(it.bytes * 1000 / (it.end - it.start))}."
                    } ?: ""))
                buttons("Check for new photos" to { startNow() })
            }
            else -> {
                show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft, "Backup is on", "Counting the photos of this phone…")
                buttons()
            }
        }
        updatePause()
    }

    private fun untilText(at: Long): String {
        val day = SimpleDateFormat("yyyyMMdd", Locale.US)
        val time = SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(at))
        return if (day.format(Date(at)) == day.format(Date())) "at $time" else "${SimpleDateFormat("EEE d MMM", Locale.getDefault()).format(Date(at))} at $time"
    }

    /** The pause button: a pause sign, or a play sign while paused; only when there is a backup to pause. */
    private fun updatePause() {
        val on = Config.loadTicket(ctx) != null && settings.enabled && PhotoSync.hasPermission(ctx)
        pauseButton.visibility = if (on) View.VISIBLE else View.GONE
        val paused = settings.paused
        pauseButton.setImageResource(if (paused) R.drawable.ic_play else R.drawable.ic_pause)
        pauseButton.contentDescription = if (paused) "Resume the backup" else "Pause the backup"
        pauseButton.setOnClickListener {
            if (paused) { PhotoSync.resume(ctx); ctx.toast("Backup resumed"); drawStatus() } else choosePause()
        }
    }

    private fun choosePause() {
        fun start(millis: Long?) {
            PhotoSync.pause(ctx, millis)
            ctx.toast(if (millis == null) "Backup paused" else "Backup paused until ${untilText(System.currentTimeMillis() + millis)}")
            drawStatus()
        }
        val hour = 3600_000L
        ctx.menu("Pause the backup", listOf(
            "15 minutes" to { start(15 * 60_000L) },
            "1 hour" to { start(hour) },
            "3 hours" to { start(3 * hour) },
            "8 hours" to { start(8 * hour) },
            "24 hours" to { start(24 * hour) },
            "Until I resume it" to { start(null) },
            "Other duration…" to {
                ctx.askText("Pause for how many hours?", "2", "Pause") { v ->
                    val hours = v.replace(',', '.').toDoubleOrNull()
                    if (hours == null || hours <= 0 || hours > 24 * 60) ctx.toast("Give a number of hours, for instance 2 or 0.5")
                    else start((hours * hour).toLong())
                }
            },
        ))
    }

    // --- History ---

    private fun drawHistory() {
        thread {
            val runs = SyncLog.runs(ctx)
            ctx.runOnUiThread {
                lastUpload = runs.firstOrNull { it.uploaded > 0 }
                history.removeAllViews()
                historyCard.visibility = if (runs.isEmpty()) View.GONE else View.VISIBLE
                val shown = if (showAll) runs else runs.take(5)
                shown.forEach { history.addView(historyRow(it)) }
                if (runs.size > shown.size) {
                    history.addView(ctx.pill("Show ${runs.size - shown.size} older") { showAll = true; drawHistory() },
                        LinearLayout.LayoutParams(-2, -2).apply { topMargin = ctx.dp(8) })
                }
            }
        }
    }

    private fun historyRow(r: SyncRun): View {
        val problem = r.outcome == SyncRun.FAILED || r.outcome == SyncRun.WAITING
        val (icon, tint, soft) = when {
            problem -> Triple(R.drawable.ic_close, R.color.bad, R.color.accent_soft)
            r.outcome == SyncRun.STOPPED || r.skipped > 0 -> Triple(R.drawable.ic_info, R.color.accent, R.color.saffron_soft)
            else -> Triple(R.drawable.ic_check, R.color.ok, R.color.ok_soft)
        }
        val badge = FrameLayout(ctx).apply {
            background = ctx.shape(ctx.col(soft), 12)
            addView(ImageView(ctx).apply { setImageResource(icon); setColorFilter(ctx.col(tint)) }, FrameLayout.LayoutParams(ctx.dp(20), ctx.dp(20), Gravity.CENTER))
        }
        val texts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(12), 0, 0, 0) }
        texts.addView(ctx.text(summary(r), 15f, weight = 600))
        texts.addView(ctx.muted(listOfNotNull(
            BackupText.when_(r.start), if (r.attempts > 1) "${r.attempts} attempts" else BackupText.duration(r.end - r.start),
            if (r.bytes > 0) size(r.bytes) else null,
            if (r.bytes > 0 && r.end - r.start >= 2000) BackupText.rate(r.bytes * 1000 / (r.end - r.start)) else null,
        ).joinToString(" · ")))
        if (problem && r.message.isNotEmpty()) {
            texts.addView(ctx.muted(BackupText.explain(r.message, settings.space)).apply { setTextColor(ctx.col(R.color.bad)) })
        }
        return LinearLayout(ctx).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, ctx.dp(8), 0, ctx.dp(8))
            addView(badge, LinearLayout.LayoutParams(ctx.dp(40), ctx.dp(40)))
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            setOnClickListener { details(r) }
        }
    }

    private fun summary(r: SyncRun): String {
        val parts = ArrayList<String>()
        if (r.uploaded > 0) parts += "${r.uploaded} backed up"
        if (r.present > 0) parts += "${r.present} already there"
        if (r.skipped > 0) parts += "${r.skipped} skipped"
        val counts = parts.joinToString(", ")
        return when (r.outcome) {
            SyncRun.WAITING -> "Node not reachable" + if (counts.isEmpty()) "" else " · $counts"
            SyncRun.FAILED -> "Problem" + if (counts.isEmpty()) "" else " · $counts"
            SyncRun.STOPPED -> "Interrupted" + if (counts.isEmpty()) "" else " · $counts"
            else -> counts.ifEmpty { "Nothing new" }
        }
    }

    private fun details(r: SyncRun) {
        val text = buildString {
            append(summary(r)).append('\n')
            append(BackupText.when_(r.start)).append(" – ").append(BackupText.when_(r.end)).append('\n')
            if (r.message.isNotEmpty()) append('\n').append(BackupText.explain(r.message, settings.space)).append("\n(").append(r.message).append(")\n")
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
}
