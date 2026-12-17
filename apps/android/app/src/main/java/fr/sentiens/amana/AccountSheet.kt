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
import android.widget.ScrollView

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
    private val settings = AccountSettings(act)

    private val changed: () -> Unit = { act.runOnUiThread { if (dialog.isShowing) render() } }

    fun show() {
        dialog = Dialog(act).apply { requestWindowFeature(Window.FEATURE_NO_TITLE) }
        sheet = LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(act.dp(8), act.dp(14), act.dp(8), act.dp(20))
            background = act.shape(act.col(R.color.panel), 24)
        }
        render()
        // The card follows the link and the backup while the sheet is open.
        NodeLink.listen(changed); SyncProgress.listen(changed)
        settings.start()
        // The tab below reads again what the galleries show, if it was changed here.
        dialog.setOnDismissListener { NodeLink.unlisten(changed); SyncProgress.unlisten(changed); settings.stop(); act.refresh() }
        dialog.setContentView(ScrollView(act).apply { addView(sheet) })
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        dialog.show()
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
        sheet.addView(row(icon(R.drawable.ic_plus), act.s(R.string.account_add), null, null) { dialog.dismiss(); act.showLogin(false) })
        Accounts.active(act)?.let { a ->
            sheet.addView(row(icon(R.drawable.ic_close), act.s(R.string.account_log_out_of, a.name), null, null) { dialog.dismiss(); act.logout(a) })
        }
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
                addView(act.text(
                    when (link.state) {
                        NodeLink.State.CHECKING -> act.s(R.string.backup_checking_connection)
                        NodeLink.State.DOWN -> link.detail.ifEmpty { act.s(R.string.link_cannot_reach) }
                        else -> act.s(R.string.backup_connected)
                    }, 13f, color))
            }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = act.dp(12) })
        })
        if (link.state == NodeLink.State.OK || link.state == NodeLink.State.SLOW) {
            box.addView(LinearLayout(act).apply {
                setPadding(0, act.dp(12), 0, 0)
                val way = when (link.route) { NodeLink.RELAY -> R.string.link_relay; NodeLink.LOCAL -> R.string.link_local; else -> R.string.link_direct }
                addView(tile(act.s(R.string.link_route), act.s(way), R.color.text), LinearLayout.LayoutParams(0, -2, 1f))
                addView(tile(act.s(R.string.link_latency), if (link.rttMs >= 0) "${link.rttMs} ms" else "–", color),
                    LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = act.dp(8) })
            })
        }
        box.addView(backupBlock(a))
        (settings.blocks.parent as? ViewGroup)?.removeView(settings.blocks)
        box.addView(settings.blocks)
        box.contentDescription = act.s(R.string.account_chip_description, a.name) + ". " + link.detail
        return box
    }

    private fun tile(label: String, value: String, valueColor: Int) = LinearLayout(act).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(act.dp(12), act.dp(8), act.dp(12), act.dp(8))
        background = act.shape(act.col(R.color.panel), 12)
        addView(act.muted(label, 11f))
        addView(act.text(value, 15f, valueColor))
    }

    private fun backupBlock(a: Account) = LinearLayout(act).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(act.dp(12), act.dp(10), act.dp(12), act.dp(10))
        background = act.shape(act.col(R.color.panel), 12)
        layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = act.dp(8) }
        addView(act.muted(act.s(R.string.sheet_backup_title), 11f))
        val run = SyncProgress.of(a.id)
        if (run != null && run.stage == SyncProgress.State.UPLOADING && run.total > 0) {
            addView(act.text(act.s(R.string.sheet_backup_running), 15f, R.color.accent))
            addView(android.widget.ProgressBar(act, null, android.R.attr.progressBarStyleHorizontal).apply {
                max = 1000
                progress = if (run.totalBytes > 0) (1000L * run.doneBytes / run.totalBytes).toInt() else (1000L * run.done / run.total).toInt()
                progressTintList = android.content.res.ColorStateList.valueOf(act.col(R.color.accent))
                progressBackgroundTintList = android.content.res.ColorStateList.valueOf(act.col(R.color.line))
            }, LinearLayout.LayoutParams(-1, act.dp(8)).apply { topMargin = act.dp(8); bottomMargin = act.dp(6) })
            addView(act.muted(
                listOf(act.s(R.string.backup_st_done_of, run.done, run.total), if (run.speed > 0) BackupText.rate(run.speed) else "")
                    .filter { it.isNotEmpty() }.joinToString(" · "), 12f))
            run.active.firstOrNull()?.let { addView(act.muted(it, 11f).apply { maxLines = 1; ellipsize = android.text.TextUtils.TruncateAt.MIDDLE }) }
        } else {
            val (text, tint) = backupText(a)
            addView(act.text(text, 15f, tint))
        }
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
}
