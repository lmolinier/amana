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
    fun show() {
        val dialog = Dialog(act).apply { requestWindowFeature(Window.FEATURE_NO_TITLE) }
        val accounts = Accounts.list(act)
        val active = Accounts.activeId(act)
        val sheet = LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(act.dp(8), act.dp(14), act.dp(8), act.dp(20))
            background = act.shape(act.col(R.color.panel), 24)
        }
        sheet.addView(act.muted(act.s(R.string.account_sheet_title), 12f).apply { setPadding(act.dp(14), 0, 0, act.dp(6)) })
        accounts.forEach { a ->
            sheet.addView(row(if (a.id == active) act.avatarWithLink(a.name, 34, NodeLink.status.state) else act.avatar(a.name), a.name, backupLine(a, a.id == active), if (a.id == active) "✓" else null) {
                dialog.dismiss()
                if (a.id != active) { Accounts.setActive(act, a.id); act.accountChanged() }
            })
        }
        sheet.addView(divider())
        sheet.addView(row(icon(R.drawable.ic_plus), act.s(R.string.account_add), null, null) { dialog.dismiss(); act.showLogin(false) })
        Accounts.active(act)?.let { a ->
            sheet.addView(row(icon(R.drawable.ic_close), act.s(R.string.account_log_out_of, a.name), null, null) { dialog.dismiss(); act.logout(a) })
        }
        dialog.setContentView(sheet)
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        dialog.show()
    }

    private fun backupLine(a: Account, inUse: Boolean): String {
        val backup = act.s(if (PhotoSettings(act, a.id).enabled) R.string.account_backup_on else R.string.account_backup_off)
        val link = if (inUse) NodeLink.status.detail else ""
        return if (link.isEmpty()) backup else "$link\n$backup"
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
