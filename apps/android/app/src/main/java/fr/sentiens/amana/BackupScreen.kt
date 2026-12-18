package fr.sentiens.amana

import android.content.res.ColorStateList
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * The whole of the photo backup on one page, in the order people look for it: how it is doing
 * (one sentence, one bar, the one thing to do about it), then what it does (on or off, where to,
 * mobile data, videos), then what it did (the recent passes).
 */
class BackupScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    /** The backup of the account in use: each account has its own. */
    private val settings: PhotoSettings get() = PhotoSettings(ctx, account)
    /** The account in use, which this tab is about. */
    private val account: String get() = Accounts.activeId(ctx)

    private fun progress() = SyncProgress.of(account)

    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    private val main = ScrollView(ctx).apply { addView(column) }
    /** The settings have a page of their own, opened from the gear on the progress. */
    private val configColumn = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    private val configPage = ScrollView(ctx).apply { addView(configColumn); visibility = View.GONE }
    override val root: View = FrameLayout(ctx).apply { addView(main); addView(configPage) }

    private fun showConfig(open: Boolean) {
        configPage.visibility = if (open) View.VISIBLE else View.GONE
        main.visibility = if (open) View.GONE else View.VISIBLE
        if (open) { configPage.scrollTo(0, 0); drawFolders() }
        else if (foldersDirty) { // what was ticked takes effect now
            foldersDirty = false
            count()
            if (settings.enabled && PhotoSync.hasPermission(ctx)) PhotoSync.runNow(ctx, account = account)
        }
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
        contentDescription = ctx.s(R.string.backup_settings_title)
    }
    private val actions = LinearLayout(ctx).apply { setPadding(0, ctx.dp(14), 0, 0) }

    // --- What it does ---
    private val enabled = Switch(ctx).apply { text = ctx.s(R.string.backup_switch_enabled); setTextColor(ctx.col(R.color.text)); textSize = 15f }
    private var foldersDirty = false
    private val exampleText = ctx.muted("", 12f).apply { setPadding(ctx.dp(2), ctx.dp(8), 0, 0) }
    /** Where the pictures go, as a row of chips to tap: the space, a subfolder, the phone's folder, the date. */
    private val pathBox = FrameLayout(ctx)
    /** One card per folder of the phone, at the foot of the page. */
    private val foldersBox = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }

    /** A square, visual switch: a pictogram, what it is, and how it is set. */
    private class Tile(val box: LinearLayout, val icon: ImageView, val title: TextView, val state: TextView)
    private fun tile(onClick: () -> Unit): Tile {
        val icon = ImageView(ctx).apply { scaleType = ImageView.ScaleType.CENTER_INSIDE }
        val title = ctx.text("", 15f, display = true)
        val state = ctx.muted("", 12f)
        val box = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ctx.dp(12), ctx.dp(14), ctx.dp(12), ctx.dp(14))
            addView(icon, LinearLayout.LayoutParams(ctx.dp(30), ctx.dp(30)))
            addView(title.apply { setPadding(0, ctx.dp(10), 0, 0) })
            addView(state)
            isClickable = true
            setOnClickListener { onClick() }
        }
        return Tile(box, icon, title, state)
    }
    private fun paint(t: Tile, on: Boolean, icon: Int, title: String, state: String) {
        t.icon.setImageResource(icon)
        t.icon.setColorFilter(ctx.col(if (on) R.color.accent else R.color.muted))
        t.title.text = title
        t.state.text = state
        t.box.background = ctx.shape(ctx.col(if (on) R.color.accent_soft else R.color.panel), 16, ctx.col(if (on) R.color.accent else R.color.line))
    }
    private val mobileTile = tile {
        settings.wifiOnly = !settings.wifiOnly; PhotoSync.apply(ctx, account); count(); drawTiles()
    }
    private val chargingTile = tile {
        settings.chargingOnly = !settings.chargingOnly; PhotoSync.apply(ctx, account); count(); drawTiles()
    }
    private val homeTile = tile {
        settings.homeOnly = !settings.homeOnly; PhotoSync.apply(ctx, account); count(); drawTiles()
    }
    /**
     * Battery saving puts an app to sleep when the screen is off: a backup of many files stops.
     * The phone asks the user once to leave this app out of it.
     */
    private fun unrestricted() = ctx.getSystemService(android.os.PowerManager::class.java)?.isIgnoringBatteryOptimizations(ctx.packageName) == true
    private val backgroundTile = tile {
        if (!unrestricted()) runCatching {
            ctx.startActivity(
                android.content.Intent(android.provider.Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, android.net.Uri.parse("package:${ctx.packageName}")),
            )
        }
    }
    private fun drawTiles() {
        val free = unrestricted()
        paint(backgroundTile, free, R.drawable.ic_battery, ctx.s(R.string.backup_tile_background), ctx.s(if (free) R.string.backup_tile_background_on else R.string.backup_tile_background_off))
        val home = settings.homeOnly
        paint(homeTile, home, if (home) R.drawable.ic_home else R.drawable.ic_public, ctx.s(R.string.backup_tile_home), ctx.s(if (home) R.string.backup_tile_home_on else R.string.backup_tile_home_off))
        val mobile = !settings.wifiOnly
        paint(mobileTile, mobile, if (mobile) R.drawable.ic_signal else R.drawable.ic_wifi, ctx.s(R.string.backup_tile_mobile), ctx.s(if (mobile) R.string.backup_tile_mobile_on else R.string.backup_tile_mobile_off))
        val charging = settings.chargingOnly
        paint(chargingTile, charging, if (charging) R.drawable.ic_battery_charging else R.drawable.ic_battery, ctx.s(R.string.backup_tile_charging), ctx.s(if (charging) R.string.backup_tile_charging_on else R.string.backup_tile_charging_off))
    }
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
            progress()?.let { drawLately(it.lately) }
            if (progress() == null) { drawHistory(); count(); drawRecent() }
        }
    }

    private fun divider() = View(ctx).apply { setBackgroundColor(ctx.col(R.color.line)); layoutParams = LinearLayout.LayoutParams(-1, ctx.dp(1)) }
    private fun row(vararg views: View) = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL; views.forEach { addView(it) } }

    init {
        column.addView(ctx.heading(ctx.s(R.string.backup_title)).apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) })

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
        column.addView(ctx.card(head, bar.apply { setPadding(0, ctx.dp(14), 0, 0) }, barText, statusCurrent, actions), ctx.cardGap())


        // The settings page: how it travels, where it goes, then what it takes.
        enabled.setOnCheckedChangeListener { _, on ->
            if (loading) return@setOnCheckedChangeListener
            if (on && !PhotoSync.hasPermission(ctx)) ctx.requestPhotoAccess()
            settings.enabled = on
            PhotoSync.apply(ctx, account)
            if (on && PhotoSync.hasPermission(ctx)) PhotoSync.runNow(ctx, account = account)
            drawStatus()
        }
        configColumn.addView(
            row(
                ctx.iconButton(R.drawable.ic_back) { showConfig(false) }.also { it.layoutParams = LinearLayout.LayoutParams(ctx.dp(36), ctx.dp(36)) },
                ctx.heading(ctx.s(R.string.backup_settings_title)).apply { setPadding(ctx.dp(10), 0, 0, 0) },
            ).apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) },
        )
        configColumn.addView(ctx.card(enabled.apply { setPadding(0, ctx.dp(2), 0, ctx.dp(2)) }), LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(6); bottomMargin = ctx.dp(12) })
        configColumn.addView(
            row(
                mobileTile.box.also { it.layoutParams = LinearLayout.LayoutParams(0, -1, 1f).apply { rightMargin = ctx.dp(4) } },
                chargingTile.box.also { it.layoutParams = LinearLayout.LayoutParams(0, -1, 1f).apply { leftMargin = ctx.dp(4); rightMargin = ctx.dp(4) } },
                homeTile.box.also { it.layoutParams = LinearLayout.LayoutParams(0, -1, 1f).apply { leftMargin = ctx.dp(4) } },
            ).apply { gravity = Gravity.TOP },
            LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(6) },
        )
        configColumn.addView(backgroundTile.box, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8) })
        configColumn.addView(ctx.card(
            ctx.text(ctx.s(R.string.backup_to), 15f).apply { setPadding(0, 0, 0, ctx.dp(8)) },
            pathBox,
            exampleText,
        ), ctx.cardGap())
        configColumn.addView(ctx.heading(ctx.s(R.string.backup_folders_title)).apply { textSize = 20f; setPadding(ctx.dp(4), ctx.dp(22), 0, ctx.dp(2)) })
        configColumn.addView(ctx.cardNote(ctx.s(R.string.backup_folders_hint)).apply { setPadding(ctx.dp(4), 0, ctx.dp(4), ctx.dp(4)) })
        configColumn.addView(foldersBox)

        // The files that are on the node.
        recentCard.addView(ctx.cardTitle(ctx.s(R.string.backup_recent_title)))
        recentCard.addView(recent)
        recentCard.visibility = View.GONE
        column.addView(recentCard, ctx.cardGap())

        // The recent passes.
        val clear = ctx.pill(ctx.s(R.string.backup_clear)) {
            ctx.confirm(ctx.s(R.string.backup_clear_title), ctx.s(R.string.backup_clear_message), ctx.s(R.string.backup_clear)) {
                SyncLog.clear(ctx, account); drawHistory()
            }
        }
        historyCard.addView(
            row(ctx.text(ctx.s(R.string.backup_activity_title), 17f, display = true).also { it.layoutParams = LinearLayout.LayoutParams(0, -2, 1f) }, clear)
                .apply { setPadding(0, 0, 0, ctx.dp(6)) },
        )
        historyCard.addView(history)
        column.addView(ctx.card(historyCard), ctx.cardGap())
    }

    override fun onShow() {
        SyncProgress.unlisten(listener)
        SyncProgress.listen(listener)
        loading = true
        enabled.isChecked = settings.enabled
        loading = false
        drawTiles()
        drawLayout()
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
        Node.async(ctx, { c -> Library.recent(c, space, 6) }) { r ->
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
        SyncProgress.unlisten(listener)
    }

    /** After the permission dialog. */
    fun permissionAnswered() {
        if (PhotoSync.hasPermission(ctx)) { PhotoSync.apply(ctx, account); if (settings.enabled) PhotoSync.runNow(ctx, account = account) }
        drawStatus(); count()
        if (configPage.visibility == View.VISIBLE) drawFolders()
    }

    private fun layoutName(key: String) = ctx.s(when (key) {
        "year_month" -> R.string.backup_layout_year_month
        "year_dash_month" -> R.string.backup_layout_year_dash_month
        "year" -> R.string.backup_layout_year
        else -> R.string.backup_layout_none
    })

    /** The path as chips to tap, and an example of where a picture goes. */
    private fun drawLayout() {
        val s = settings
        val date = PhotoSync.datePattern(s.layout).takeIf { it.isNotEmpty() }?.let { SimpleDateFormat(it, Locale.US).format(Date()) }
        val tap = { i: Int ->
            when (i) {
                0 -> chooseSpace()
                1 -> ctx.askText(ctx.s(R.string.backup_subfolder), s.subfolder, hint = ctx.s(R.string.backup_subfolder_hint), allowEmpty = true) { settings.subfolder = it; drawLayout() }
                2 -> { settings.byFolder = !settings.byFolder; drawLayout() }
                else -> ctx.menu(ctx.s(R.string.backup_layout), PhotoSync.LAYOUTS.map { key ->
                    (layoutName(key) + if (key == settings.layout) "  ✓" else "") to { settings.layout = key; drawLayout() }
                })
            }
        }
        // The path, on one line like an address bar: space / subfolder / phone folder / date. What is
        // switched off (or still empty) is dimmed and struck; each part opens its own choice.
        val parts = listOf(
            Triple(s.space, true, false),
            Triple(s.subfolder.ifEmpty { "+" }, s.subfolder.isNotEmpty(), s.subfolder.isEmpty()),
            Triple("Camera", s.byFolder, !s.byFolder),
            Triple(date ?: "2026/12", date != null, date == null),
        )
        val bar = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL; setPadding(ctx.dp(8), ctx.dp(4), ctx.dp(8), ctx.dp(4)) }
        bar.addView(ctx.icon(R.drawable.ic_folder, R.color.accent, 20), LinearLayout.LayoutParams(ctx.dp(20), ctx.dp(20)).apply { rightMargin = ctx.dp(4) })
        parts.forEachIndexed { i, (label, on, off) ->
            if (i > 0) bar.addView(ctx.muted("/", 15f))
            bar.addView(ctx.text(label, 15f).apply {
                setPadding(ctx.dp(8), ctx.dp(8), ctx.dp(8), ctx.dp(8))
                setTextColor(ctx.col(if (on) R.color.text else R.color.muted))
                if (off && i != 1) paintFlags = paintFlags or android.graphics.Paint.STRIKE_THRU_TEXT_FLAG
                if (i == 0) typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL)
                isClickable = true
                setOnClickListener { tap(i) }
            })
        }
        val scroller = HorizontalScrollView(ctx).apply {
            isHorizontalScrollBarEnabled = false
            background = ctx.shape(ctx.col(R.color.panel2), 12)
            addView(bar)
        }
        pathBox.removeAllViews()
        pathBox.addView(scroller)
        exampleText.text = ctx.s(R.string.backup_path_hint)
    }

    private var foldersGeneration = 0

    /** One card per folder of the phone: a few of its pictures, how many files, and a cloud to back it up or not. */
    private fun drawFolders() {
        val mine = ++foldersGeneration
        foldersBox.removeAllViews()
        if (!PhotoSync.hasPermission(ctx)) {
            foldersBox.addView(ctx.pill(ctx.s(R.string.backup_folders_grant), primary = true) { ctx.requestPhotoAccess() }, LinearLayout.LayoutParams(-2, -2).apply { topMargin = ctx.dp(8) })
            return
        }
        val wait = ctx.loadingView().apply { layoutParams = LinearLayout.LayoutParams(-1, ctx.dp(120)) }
        foldersBox.addView(wait)
        Background.io.execute {
            val found = PhotoSync.folders(ctx)
            ctx.runOnUiThread {
                if (mine != foldersGeneration) return@runOnUiThread
                foldersBox.removeView(wait)
                if (found.isEmpty()) { foldersBox.addView(ctx.muted(ctx.s(R.string.backup_folders_empty), 14f).apply { setPadding(ctx.dp(4), ctx.dp(8), 0, 0) }); return@runOnUiThread }
                val chosen = settings.folders
                val on = found.filter { f -> chosen == null || chosen.any { it.first == f.id } }.map { it.id }.toMutableSet()
                for (folder in found) foldersBox.addView(folderCard(folder, on, found, mine), ctx.cardGap())
            }
        }
    }

    private fun folderCard(folder: PhotoSync.Folder, on: MutableSet<String>, all: List<PhotoSync.Folder>, generation: Int): View {
        val cloud = ImageView(ctx).apply { scaleType = ImageView.ScaleType.CENTER_INSIDE; setPadding(ctx.dp(8), ctx.dp(8), ctx.dp(8), ctx.dp(8)) }
        val state = ctx.muted("", 13f)
        val strip = LinearLayout(ctx).apply { setPadding(0, ctx.dp(10), 0, 0) }
        // Four squares side by side, whatever the folder holds.
        val cell = (ctx.resources.displayMetrics.widthPixels - ctx.dp(32 + 36 + 18)) / 4
        val card = ctx.card(
            row(
                LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(ctx.text(folder.name, 16f, display = true))
                    addView(state)
                }.also { it.layoutParams = LinearLayout.LayoutParams(0, -2, 1f) },
                cloud.also { it.layoutParams = LinearLayout.LayoutParams(ctx.dp(44), ctx.dp(44)) },
            ),
            strip,
        )
        fun draw() {
            val yes = folder.id in on
            cloud.setImageResource(if (yes) R.drawable.ic_cloud else R.drawable.ic_cloud_off)
            cloud.setColorFilter(ctx.col(if (yes) R.color.accent else R.color.muted))
            cloud.background = ctx.shape(ctx.col(if (yes) R.color.accent_soft else R.color.panel2), 22)
            state.text = ctx.resources.getQuantityString(R.plurals.backup_folder_files, folder.count, folder.count) + " · " + ctx.s(if (yes) R.string.backup_folder_on else R.string.backup_folder_off)
            strip.alpha = if (yes) 1f else 0.4f
        }
        draw()
        card.setOnClickListener {
            if (folder.id in on) on.remove(folder.id) else on.add(folder.id)
            // Every folder ticked is the same as no choice: folders that appear later are taken too.
            settings.folders = if (on.size == all.size) null else all.filter { it.id in on }.map { it.id to it.name }
            settings.resetProgress() // the mark is past what a newly ticked folder holds
            PhotoSync.apply(ctx, account)
            foldersDirty = true
            draw()
        }
        Background.io.execute {
            val samples = PhotoSync.samples(ctx, folder.id)
            for (sample in samples) {
                val bitmap = PhotoSync.thumbnail(ctx, sample, 240)
                ctx.runOnUiThread {
                    if (generation != foldersGeneration) return@runOnUiThread
                    strip.addView(FrameLayout(ctx).apply {
                        background = ctx.shape(ctx.col(R.color.panel2), 8)
                        clipToOutline = true
                        addView(ImageView(ctx).apply { scaleType = ImageView.ScaleType.CENTER_CROP; setImageBitmap(bitmap) }, FrameLayout.LayoutParams(-1, -1))
                        if (sample.video) addView(ctx.icon(R.drawable.ic_play, R.color.accent_on, 20), FrameLayout.LayoutParams(ctx.dp(20), ctx.dp(20), Gravity.CENTER))
                    }, LinearLayout.LayoutParams(cell, cell).apply { rightMargin = ctx.dp(6) })
                }
            }
        }
        return card
    }

    private fun chooseSpace() {
        Node.async(ctx, { it.spaces() }) { r ->
            r.onSuccess { spaces ->
                val mine = spaces.filter { it.owned }.map { it.name }
                if (mine.isEmpty()) { ctx.toast(ctx.s(R.string.backup_no_space_yours)); return@onSuccess }
                ctx.menu(ctx.s(R.string.backup_to), mine.map { name ->
                    (if (name == settings.space) "$name  ✓" else name) to {
                        settings.space = name
                        drawLayout()
                        drawStatus()
                    }
                })
            }.onFailure { ctx.toast(BackupText.explain(ctx, Node.message(it), settings.space)) }
        }
    }

    /** Which reading of the counts is the latest: an older one that ends after a newer one is dropped. */
    private var countGeneration = 0

    private fun count() {
        val mine = ++countGeneration
        Background.io.execute {
            val counts = runCatching { PhotoSync.counts(ctx, account) }.getOrNull()
            val snap = Snapshot(counts?.first ?: -1, counts?.second ?: -1, PhotoSync.blocker(ctx, account), PhotoSync.nextScheduled(ctx, account))
            ctx.runOnUiThread { if (mine == countGeneration) { snapshot = snap; drawStatus() } }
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
        if (!PhotoSync.hasPermission(ctx)) { ctx.requestPhotoAccess(); return }
        PhotoSync.apply(ctx, account)
        PhotoSync.runNow(ctx, anyNetwork, account)
        ctx.toast(ctx.s(R.string.backup_started))
    }

    private fun drawStatus() {
        statusCurrent.visibility = View.GONE
        val running = progress()
        if (running != null) {
            show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft,
                when {
                    running.stage == SyncProgress.State.CONNECTING -> ctx.s(R.string.backup_st_connecting)
                    running.stage == SyncProgress.State.LISTING -> ctx.s(R.string.backup_st_listing)
                    running.total == 0 -> ctx.s(R.string.backup_st_nothing_new)
                    else -> ctx.s(R.string.backup_st_running)
                },
                if (running.stage != SyncProgress.State.UPLOADING || running.total == 0) "" else listOf(ctx.s(R.string.backup_st_done_of, running.done, running.total), ctx.s(R.string.backup_st_sent, size(running.bytes)), if (running.speed > 0) BackupText.rate(running.speed) else "").filter { it.isNotEmpty() }.joinToString(" · "))
            bar.visibility = if (running.stage == SyncProgress.State.UPLOADING && running.total > 0) View.VISIBLE else View.GONE
            bar.progress = if (running.totalBytes > 0) (1000L * running.doneBytes / running.totalBytes).toInt() else (1000L * running.done / running.total.coerceAtLeast(1)).toInt()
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
            barText.text = ctx.s(R.string.backup_st_saved_of, saved, total)
            barText.visibility = View.VISIBLE
        } else { bar.visibility = View.GONE; barText.visibility = View.GONE }

        val last = settings.last
        val leftText = if (pending > 0) ctx.s(R.string.backup_left, BackupText.files(ctx, pending)) + " " else ""
        when {
            Config.loadTicket(ctx) == null -> {
                show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft, ctx.s(R.string.backup_st_no_account), ctx.s(R.string.backup_st_no_account_detail))
                buttons(ctx.s(R.string.login_button) to { act.showLogin(false) })
            }
            !settings.enabled -> {
                show(R.drawable.ic_info, R.color.muted, R.color.panel2, ctx.s(R.string.backup_st_off),
                    ctx.s(R.string.backup_st_off_detail))
                buttons(ctx.s(R.string.backup_turn_on) to { enabled.isChecked = true })
            }
            !allowed -> {
                show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft, ctx.s(R.string.backup_st_allow),
                    ctx.s(R.string.backup_st_allow_detail))
                buttons(ctx.s(R.string.backup_allow_access) to { ctx.requestPhotoAccess() })
            }
            settings.paused -> {
                val until = settings.pausedUntil
                show(R.drawable.ic_info, R.color.muted, R.color.panel2, ctx.s(R.string.backup_st_paused),
                    (if (until == Long.MAX_VALUE) ctx.s(R.string.backup_paused_until_resume) + " " else ctx.s(R.string.backup_resumes, untilText(until)) + " ") + leftText.trim())
                buttons()
            }
            last != null && (last.outcome == SyncRun.WAITING || last.outcome == SyncRun.FAILED) && System.currentTimeMillis() - last.at < 6 * 3600_000L -> {
                val why = BackupText.explain(ctx, last.message, settings.space)
                show(R.drawable.ic_close, R.color.bad, R.color.accent_soft,
                    if (last.outcome == SyncRun.WAITING) ctx.s(R.string.backup_st_unreachable) else ctx.s(R.string.backup_st_problem),
                    "$why\n${leftText}" + ctx.s(R.string.backup_tried, BackupText.when_(ctx, last.at)))
                buttons(ctx.s(R.string.backup_try_again) to { startNow() }, ctx.s(R.string.backup_details) to { SyncLog.runs(ctx, account).firstOrNull()?.let { details(it) } ?: ctx.toast(ctx.s(R.string.backup_nothing_to_show)) })
            }
            pending > 0 && snap?.blocker != null -> {
                show(R.drawable.ic_info, R.color.accent, R.color.saffron_soft, ctx.s(when (snap.blocker) { PhotoSync.BLOCK_WIFI -> R.string.backup_wait_wifi; PhotoSync.BLOCK_BATTERY -> R.string.backup_wait_battery; PhotoSync.BLOCK_CHARGING -> R.string.backup_wait_charging; PhotoSync.BLOCK_HOME -> R.string.backup_wait_home; else -> R.string.backup_wait_network }),
                    leftText + ctx.s(when (snap.blocker) { PhotoSync.BLOCK_WIFI -> R.string.backup_wait_wifi_detail; PhotoSync.BLOCK_BATTERY -> R.string.backup_wait_battery_detail; PhotoSync.BLOCK_CHARGING -> R.string.backup_wait_charging_detail; PhotoSync.BLOCK_HOME -> R.string.backup_wait_home_detail; else -> R.string.backup_wait_network_detail }))
                if (snap.blocker == PhotoSync.BLOCK_WIFI) buttons(ctx.s(R.string.backup_use_mobile_once) to { startNow(anyNetwork = true) })
                else buttons()
            }
            pending > 0 -> {
                val next = snap?.next ?: 0L
                val soon = if (next > System.currentTimeMillis()) ctx.s(R.string.backup_next_around, SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(next))) else ctx.s(R.string.backup_next_hour)
                show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft, ctx.s(R.string.backup_st_to_back_up, BackupText.files(ctx, pending)), soon)
                buttons(ctx.s(R.string.backup_now) to { startNow() })
            }
            pending == 0 -> {
                val when_ = settings.lastGood.takeIf { it > 0 }?.let { ctx.s(R.string.backup_last_backup, BackupText.when_(ctx, it)) } ?: ctx.s(R.string.backup_new_as_appear)
                show(R.drawable.ic_check, R.color.ok, R.color.ok_soft, ctx.s(R.string.backup_st_complete),
                    ctx.s(R.string.backup_complete_detail, settings.space, when_) + (lastUpload?.takeIf { it.end - it.start >= 2000 }?.let {
                        "\n" + ctx.s(R.string.backup_last_upload, BackupText.files(ctx, it.uploaded), size(it.bytes), BackupText.rate(it.bytes * 1000 / (it.end - it.start)))
                    } ?: ""))
                buttons(ctx.s(R.string.backup_check_new) to { startNow() })
            }
            else -> {
                show(R.drawable.ic_sync, R.color.accent, R.color.accent_soft, ctx.s(R.string.backup_st_on), ctx.s(R.string.backup_st_counting))
                buttons()
            }
        }
        updatePause()
    }

    private fun untilText(at: Long): String {
        val day = SimpleDateFormat("yyyyMMdd", Locale.US)
        val time = SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(at))
        return if (day.format(Date(at)) == day.format(Date())) ctx.s(R.string.backup_at_time, time) else ctx.s(R.string.backup_day_at_time, SimpleDateFormat("EEE d MMM", Locale.getDefault()).format(Date(at)), time)
    }

    /** The pause button: a pause sign, or a play sign while paused; only when there is a backup to pause. */
    private fun updatePause() {
        val on = Config.loadTicket(ctx) != null && settings.enabled && PhotoSync.hasPermission(ctx)
        pauseButton.visibility = if (on) View.VISIBLE else View.GONE
        val paused = settings.paused
        pauseButton.setImageResource(if (paused) R.drawable.ic_play else R.drawable.ic_pause)
        pauseButton.contentDescription = if (paused) ctx.s(R.string.backup_resume_description) else ctx.s(R.string.backup_pause_description)
        pauseButton.setOnClickListener {
            if (paused) { PhotoSync.resume(ctx, account); ctx.toast(ctx.s(R.string.backup_resumed)); drawStatus() } else choosePause()
        }
    }

    private fun choosePause() {
        fun start(millis: Long?) {
            PhotoSync.pause(ctx, millis, account)
            ctx.toast(if (millis == null) ctx.s(R.string.backup_paused_toast) else ctx.s(R.string.backup_paused_until_toast, untilText(System.currentTimeMillis() + millis)))
            drawStatus()
        }
        val hour = 3600_000L
        ctx.menu(ctx.s(R.string.backup_pause_menu), listOf(
            ctx.s(R.string.backup_pause_15m) to { start(15 * 60_000L) },
            ctx.s(R.string.backup_pause_1h) to { start(hour) },
            ctx.s(R.string.backup_pause_3h) to { start(3 * hour) },
            ctx.s(R.string.backup_pause_8h) to { start(8 * hour) },
            ctx.s(R.string.backup_pause_24h) to { start(24 * hour) },
            ctx.s(R.string.backup_pause_until_resume) to { start(null) },
            ctx.s(R.string.backup_pause_other) to {
                ctx.askText(ctx.s(R.string.backup_pause_ask), "2", ctx.s(R.string.backup_pause_action)) { v ->
                    val hours = v.replace(',', '.').toDoubleOrNull()
                    if (hours == null || hours <= 0 || hours > 24 * 60) ctx.toast(ctx.s(R.string.backup_pause_invalid))
                    else start((hours * hour).toLong())
                }
            },
        ))
    }

    // --- History ---

    private var historyGeneration = 0

    private fun drawHistory() {
        val mine = ++historyGeneration
        Background.io.execute {
            val runs = SyncLog.runs(ctx, account)
            ctx.runOnUiThread {
                if (mine != historyGeneration) return@runOnUiThread
                lastUpload = runs.firstOrNull { it.uploaded > 0 }
                history.removeAllViews()
                historyCard.visibility = if (runs.isEmpty()) View.GONE else View.VISIBLE
                val shown = if (showAll) runs else runs.take(5)
                shown.forEach { history.addView(historyRow(it)) }
                if (runs.size > shown.size) {
                    history.addView(ctx.pill(ctx.s(R.string.backup_show_older, runs.size - shown.size)) { showAll = true; drawHistory() },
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
            BackupText.when_(ctx, r.start), if (r.attempts > 1) ctx.s(R.string.backup_attempts, r.attempts) else BackupText.duration(ctx, r.end - r.start),
            if (r.bytes > 0) size(r.bytes) else null,
            if (r.bytes > 0 && r.end - r.start >= 2000) BackupText.rate(r.bytes * 1000 / (r.end - r.start)) else null,
        ).joinToString(" · ")))
        if (problem && r.message.isNotEmpty()) {
            texts.addView(ctx.muted(BackupText.explain(ctx, r.message, settings.space)).apply { setTextColor(ctx.col(R.color.bad)) })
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
        if (r.uploaded > 0) parts += ctx.s(R.string.backup_sum_uploaded, r.uploaded)
        if (r.present > 0) parts += ctx.s(R.string.backup_sum_present, r.present)
        if (r.skipped > 0) parts += ctx.s(R.string.backup_sum_skipped, r.skipped)
        val counts = parts.joinToString(", ")
        return when (r.outcome) {
            SyncRun.WAITING -> ctx.s(R.string.backup_sum_waiting) + if (counts.isEmpty()) "" else " · $counts"
            SyncRun.FAILED -> ctx.s(R.string.backup_sum_failed) + if (counts.isEmpty()) "" else " · $counts"
            SyncRun.STOPPED -> ctx.s(R.string.backup_sum_stopped) + if (counts.isEmpty()) "" else " · $counts"
            else -> counts.ifEmpty { ctx.s(R.string.backup_sum_nothing) }
        }
    }

    private fun details(r: SyncRun) {
        val text = buildString {
            append(summary(r)).append('\n')
            append(BackupText.when_(ctx, r.start)).append(" – ").append(BackupText.when_(ctx, r.end)).append('\n')
            if (r.message.isNotEmpty()) append('\n').append(BackupText.explain(ctx, r.message, settings.space)).append("\n(").append(r.message).append(")\n")
            if (r.files.isNotEmpty()) append('\n')
            r.files.forEach { f ->
                when (f.status) {
                    SyncFile.UPLOADED -> append("↑ ${f.name} (${size(f.size)})\n")
                    SyncFile.SKIPPED -> append("– ${f.name}: ${f.detail}\n")
                    else -> append("✗ ${f.name}: ${f.detail}\n")
                }
            }
            if (r.filesCut > 0) append(ctx.s(R.string.backup_and_more, r.filesCut)).append("\n")
        }.trim()
        android.app.AlertDialog.Builder(ctx, R.style.Theme_Amana_Dialog)
            .setTitle(ctx.s(R.string.backup_pass_title)).setMessage(text).setPositiveButton(ctx.s(R.string.backup_close), null).show()
    }
}
