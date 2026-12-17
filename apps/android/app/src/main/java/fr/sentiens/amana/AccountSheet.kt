package fr.sentiens.amana

import android.app.Dialog
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.widget.FrameLayout
import android.widget.LinearLayout

/** The round mark of an account: its first letter, in the brand's colour. */
fun MainActivity.avatar(name: String, size: Int = 34): View = FrameLayout(this).apply {
    background = shape(col(R.color.accent), size)
    addView(
        text(name.trim().take(1).uppercase().ifEmpty { "?" }, size * 0.42f, R.color.accent_on, display = true)
            .apply { gravity = Gravity.CENTER },
        FrameLayout.LayoutParams(-1, -1),
    )
    layoutParams = LinearLayout.LayoutParams(dp(size), dp(size))
}

/** The mark of an account with a small dot at its corner: the state of the link with its node. */
fun MainActivity.avatarWithLink(name: String, size: Int, state: NodeLink.State): View = FrameLayout(this).apply {
    val dot = (size * 0.36f).toInt().coerceAtLeast(9)
    addView(avatar(name, size).apply { layoutParams = FrameLayout.LayoutParams(dp(size), dp(size)) })
    addView(View(context).apply { background = shape(col(NodeLink.color(state)), dot, col(R.color.bg)).apply { setStroke(dp(2), col(R.color.bg)) } },
        FrameLayout.LayoutParams(dp(dot), dp(dot), Gravity.BOTTOM or Gravity.END))
    layoutParams = LinearLayout.LayoutParams(dp(size), dp(size))
}

/**
 * The accounts of the phone, in a sheet from the bottom of the screen: the one in use is ticked,
 * a tap on another switches to it, and the sheet ends with adding an account and logging out.
 */
class AccountSheet(private val act: MainActivity) {
    private lateinit var dialog: Dialog
    private lateinit var sheet: LinearLayout

    /** The spaces of the account in use: those kept on the phone, then the node's. */
    private var spaces: List<String> = emptyList()

    private val changed: () -> Unit = { act.runOnUiThread { if (dialog.isShowing) render() } }

    fun show() {
        dialog = Dialog(act).apply { requestWindowFeature(Window.FEATURE_NO_TITLE) }
        sheet = LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(act.dp(8), act.dp(14), act.dp(8), act.dp(20))
            background = act.shape(act.col(R.color.panel), 24)
        }
        spaces = Accounts.activeId(act).let { id -> FileListings.readSpaces(act, id) ?: emptyList() }
        render()
        askSpaces()
        // The card follows the link and the backup while the sheet is open.
        NodeLink.listen(changed); SyncProgress.listen(changed)
        dialog.setOnDismissListener { NodeLink.unlisten(changed); SyncProgress.unlisten(changed) }
        dialog.setContentView(sheet)
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        dialog.show()
    }

    private fun askSpaces() {
        val account = Accounts.activeId(act)
        Node.async(act, { c -> c.spaces().map { it.name } }) { r ->
            r.onSuccess { names ->
                FileListings.writeSpaces(act, account, names)
                if (names != spaces) { spaces = names; if (dialog.isShowing) render() }
            }
        }
    }

    private fun render() {
        sheet.removeAllViews()
        val accounts = Accounts.list(act)
        val active = Accounts.activeId(act)
        sheet.addView(act.muted(act.s(R.string.account_sheet_title), 12f).apply { setPadding(act.dp(14), 0, 0, act.dp(6)) })
        accounts.firstOrNull { it.id == active }?.let { sheet.addView(card(it)) }
        accounts.filter { it.id != active }.forEach { a ->
            sheet.addView(row(act.avatar(a.name), a.name, backupText(a).first, null) {
                dialog.dismiss()
                Accounts.setActive(act, a.id); act.accountChanged()
            })
        }
        sheet.addView(divider())
        sheet.addView(row(icon(R.drawable.ic_settings), act.s(R.string.account_app_settings), null, null) { dialog.dismiss(); PhoneSettings(act).show() })
        sheet.addView(row(icon(R.drawable.ic_plus), act.s(R.string.account_add), null, null) { dialog.dismiss(); act.showLogin(false) })
    }

    /** The account in use: how its node is reached, and how its photo backup is doing (live while a pass runs). */
    private fun card(a: Account): View {
        val link = NodeLink.status
        val color = NodeLink.color(link.state)
        val box = LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(act.dp(14), act.dp(14), act.dp(14), act.dp(14))
            background = act.shape(act.col(R.color.bg), 18)
            layoutParams = LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = act.dp(6) }
        }
        box.addView(LinearLayout(act).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(act.avatarWithLink(a.name, 44, link.state))
            addView(LinearLayout(act).apply {
                orientation = LinearLayout.VERTICAL
                addView(act.text(a.name, 17f, display = true))
                // Connected, the tiles below say it all; the line is for when the node is not reached.
                when (link.state) {
                    NodeLink.State.CHECKING -> addView(act.text(act.s(R.string.backup_checking_connection), 13f, color))
                    NodeLink.State.DOWN -> addView(act.text(link.detail.ifEmpty { act.s(R.string.link_cannot_reach) }, 13f, color))
                    else -> Unit
                }
            }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = act.dp(12) })
            addView(act.text(act.s(R.string.logout_action), 13f, R.color.accent).apply {
                setPadding(act.dp(10), act.dp(8), act.dp(10), act.dp(8))
                background = act.pressable(0, 10)
                setOnClickListener { dialog.dismiss(); act.logout(a) }
            })
        })
        if (spaces.isNotEmpty()) {
            val now = CurrentSpace.get(act, a.id)?.takeIf { it in spaces } ?: spaces.first()
            box.addView(act.muted(act.s(R.string.account_space), 11f).apply { setPadding(act.dp(2), act.dp(12), 0, act.dp(4)) })
            box.addView(act.chips(spaces.map { it to (it == now) }) { i ->
                if (spaces[i] != now) { CurrentSpace.set(act, a.id, spaces[i]); dialog.dismiss(); act.spaceChanged() }
            })
        }
        // The node, the backup and the configuration: three tiles of one look, on one line.
        box.addView(LinearLayout(act).apply {
            layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = act.dp(10) }
            addView(nodeTile(link, color), tileParams(first = true))
            addView(backupTile(a), tileParams())
            addView(configTile(), tileParams())
        })
        box.contentDescription = act.s(R.string.account_chip_description, a.name) + ". " + link.detail
        return box
    }

    private fun tileParams(first: Boolean = false) = LinearLayout.LayoutParams(0, -1, 1f).apply { if (!first) leftMargin = act.dp(8) }

    /**
     * One tile: a round pictogram, a name and a line under it, and what goes below (a bar). All
     * three tiles of the card are made by it, so they look alike; a tap goes where [onTap] says.
     */
    private fun tile(icon: Int, lit: Int?, name: String, line: String?, lineColor: Int, below: View?, onTap: (() -> Unit)?) = LinearLayout(act).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER_HORIZONTAL
        setPadding(act.dp(8), act.dp(10), act.dp(8), act.dp(10))
        background = if (onTap != null) act.pressable(act.col(R.color.panel), 12) else act.shape(act.col(R.color.panel), 12)
        addView(FrameLayout(act).apply {
            background = act.shape(if (lit != null) act.col(lit) else act.col(R.color.line), 34)
            addView(act.icon(icon, if (lit != null) R.color.accent_on else R.color.muted, 18)
                .apply { layoutParams = FrameLayout.LayoutParams(act.dp(18), act.dp(18), Gravity.CENTER) })
        }, LinearLayout.LayoutParams(act.dp(34), act.dp(34)))
        addView(act.text(name, 13f).apply { gravity = Gravity.CENTER; setPadding(0, act.dp(6), 0, 0) })
        if (line != null) addView(act.text(line, 12f, lineColor).apply { gravity = Gravity.CENTER; maxLines = 2 })
        if (below != null) addView(below)
        if (onTap != null) { isClickable = true; setOnClickListener { onTap() } }
    }

    /** How the node is reached. */
    private fun route(link: NodeLink.Status) = act.s(when (link.route) { NodeLink.RELAY -> R.string.link_relay; NodeLink.LOCAL -> R.string.link_local; else -> R.string.link_direct })

    /** The node: how it is reached, and its latency as a number and as a bar that fills as it grows. */
    private fun nodeTile(link: NodeLink.Status, color: Int): View {
        val up = link.state == NodeLink.State.OK || link.state == NodeLink.State.SLOW
        val share = if (up && link.rttMs >= 0) (link.rttMs.coerceAtMost(LATENCY_FULL_MS)).toFloat() / LATENCY_FULL_MS else 0f
        val bar = LinearLayout(act).apply {
            weightSum = 1f
            background = act.shape(act.col(R.color.line), 4)
            val fill = share.coerceAtLeast(0.04f)
            addView(View(act).apply { background = act.shape(act.col(color), 4) }, LinearLayout.LayoutParams(0, act.dp(5), fill))
            addView(View(act), LinearLayout.LayoutParams(0, act.dp(5), 1f - fill))
            layoutParams = LinearLayout.LayoutParams(-1, act.dp(5)).apply { topMargin = act.dp(6) }
        }
        return tile(R.drawable.ic_signal, color, route(link), if (up && link.rttMs >= 0) "${link.rttMs} ms" else "–", color, if (up) bar else null, null)
    }

    /** The photo backup: lit when it is on, crossed out when it is off, and where it stands; a tap opens its tab. */
    private fun backupTile(a: Account): View {
        val on = PhotoSettings(act, a.id).enabled
        val run = SyncProgress.of(a.id)
        val running = run != null && run.stage == SyncProgress.State.UPLOADING && run.total > 0
        val (text, tint) = if (running) act.s(R.string.sheet_backup_running) to R.color.accent else backupText(a)
        val bar = if (!running) null else android.widget.ProgressBar(act, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = 1000
            progress = if (run!!.totalBytes > 0) (1000L * run.doneBytes / run.totalBytes).toInt() else (1000L * run.done / run.total).toInt()
            progressTintList = android.content.res.ColorStateList.valueOf(act.col(R.color.accent))
            progressBackgroundTintList = android.content.res.ColorStateList.valueOf(act.col(R.color.line))
            layoutParams = LinearLayout.LayoutParams(-1, act.dp(5)).apply { topMargin = act.dp(6) }
        }
        return tile(if (on) R.drawable.ic_cloud else R.drawable.ic_cloud_off, if (on) R.color.accent else null, act.s(R.string.sheet_backup_title), text, tint, bar) {
            dialog.dismiss(); act.show(MainActivity.BACKUP)
        }
    }

    /** The account's own settings, on their page. */
    private fun configTile(): View = tile(R.drawable.ic_settings, null, act.s(R.string.account_config), null, R.color.muted, null) {
        dialog.dismiss(); AccountSettings(act).show()
    }

    /** One line about an account's backup, and its colour: from the settings and the last pass, no network. */
    private fun backupText(a: Account): Pair<String, Int> {
        val s = PhotoSettings(act, a.id)
        val run = SyncProgress.of(a.id)
        if (!s.enabled) return act.s(R.string.sheet_backup_off) to R.color.muted
        if (run != null) return act.s(R.string.sheet_backup_running) to R.color.accent
        if (s.paused) return act.s(R.string.sheet_backup_paused) to R.color.warn
        val last = s.last ?: return act.s(R.string.sheet_backup_never) to R.color.muted
        val at = BackupText.when_(act, last.at)
        return when (last.outcome) {
            SyncRun.DONE -> act.s(R.string.sheet_backup_up_to_date, at) to R.color.ok
            SyncRun.WAITING -> act.s(R.string.sheet_backup_waiting, at) to R.color.warn
            SyncRun.STOPPED -> act.s(R.string.sheet_backup_stopped, at) to R.color.warn
            else -> act.s(R.string.sheet_backup_failed, at) to R.color.bad
        }
    }

    private fun icon(res: Int): View = FrameLayout(act).apply {
        background = act.shape(act.col(R.color.bg), 34)
        addView(act.icon(res, R.color.muted, 18).apply { layoutParams = FrameLayout.LayoutParams(act.dp(18), act.dp(18), Gravity.CENTER) })
        layoutParams = LinearLayout.LayoutParams(act.dp(34), act.dp(34))
    }

    private fun divider() = View(act).apply {
        setBackgroundColor(act.col(R.color.line))
        layoutParams = LinearLayout.LayoutParams(-1, 1).apply { topMargin = act.dp(8); bottomMargin = act.dp(8) }
    }

    private fun row(lead: View, title: String, note: String?, trail: String?, onTap: () -> Unit) = LinearLayout(act).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(act.dp(14), act.dp(10), act.dp(14), act.dp(10))
        background = act.pressable(0, 14)
        isClickable = true
        setOnClickListener { onTap() }
        addView(lead)
        addView(LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            addView(act.text(title, 15f))
            if (note != null) addView(act.muted(note, 12f))
        }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = act.dp(12) })
        if (trail != null) addView(act.text(trail, 18f, R.color.accent))
    }

    private companion object {
        /** The latency at which the bar is full. */
        const val LATENCY_FULL_MS = 300L
    }
}
