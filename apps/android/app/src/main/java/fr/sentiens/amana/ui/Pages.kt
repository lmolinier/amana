package fr.sentiens.amana.ui

import fr.sentiens.amana.*
import android.app.Dialog
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.LinearLayout

/**
 * A page over the app: a close button and a header on top, and `body` (which scrolls by itself)
 * under them. [onClose] runs when it goes away, however it does.
 */
fun MainActivity.openPage(header: View, body: View, onClose: () -> Unit = {}): Dialog {
    val dialog = Dialog(this, android.R.style.Theme_Black_NoTitleBar)
    val page = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setBackgroundColor(col(R.color.bg))
        fitsSystemWindows = true
        addView(LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(8), dp(16), 0)
            addView(iconButton(R.drawable.ic_close) { dialog.dismiss() })
            addView(header)
        })
        addView(body, LinearLayout.LayoutParams(-1, 0, 1f))
    }
    dialog.setContentView(page, ViewGroup.LayoutParams(-1, -1))
    dialog.window?.apply {
        setBackgroundDrawable(android.graphics.drawable.ColorDrawable(col(R.color.bg)))
        colorSystemBars(col(R.color.bg))
    }
    dialog.setOnDismissListener { onClose() }
    dialog.show()
    return dialog
}

/** The status and navigation bars take the page's colour (the window APIs for it are deprecated, with no replacement before Android 15). */
@Suppress("DEPRECATION")
private fun android.view.Window.colorSystemBars(color: Int) {
    statusBarColor = color
    navigationBarColor = color
}
