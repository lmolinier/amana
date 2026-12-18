package fr.sentiens.amana.ui

import fr.sentiens.amana.*
import android.app.Dialog
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.view.Gravity
import android.view.ViewGroup
import android.view.Window
import android.widget.ImageView
import android.widget.LinearLayout

private const val REPOSITORY = "https://github.com/lmolinier/amana"

/** The "about" of the app, opened by the logo: the mark, the version, what it is, and where to read more. */
object AboutDialog {
    fun show(ctx: Context) {
        val version = ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName.orEmpty()
        val dialog = Dialog(ctx).apply { requestWindowFeature(Window.FEATURE_NO_TITLE) }
        val sheet = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(ctx.dp(24), ctx.dp(28), ctx.dp(24), ctx.dp(20))
            background = ctx.shape(ctx.col(R.color.panel), 24)
        }
        sheet.addView(ImageView(ctx).apply {
            setImageResource(R.drawable.logo_horizontal); adjustViewBounds = true
            contentDescription = ctx.getString(R.string.app_name)
        }, LinearLayout.LayoutParams(ctx.dp(200), -2))
        sheet.addView(ctx.text(ctx.getString(R.string.about_version, version), 15f, R.color.accent, 600).apply { gravity = Gravity.CENTER },
            LinearLayout.LayoutParams(-2, -2).apply { topMargin = ctx.dp(14) })
        sheet.addView(ctx.muted(ctx.getString(R.string.about_summary), 14f).apply { gravity = Gravity.CENTER },
            LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(10); bottomMargin = ctx.dp(18) })

        fun link(label: String, url: String, icon: Int? = null) {
            sheet.addView(LinearLayout(ctx).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER
                setPadding(ctx.dp(16), ctx.dp(12), ctx.dp(16), ctx.dp(12))
                background = ctx.pressable(ctx.col(R.color.panel2), 14)
                isClickable = true
                setOnClickListener {
                    runCatching { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
                        .onFailure { ctx.toast(url) }
                }
                if (icon != null) addView(ctx.icon(icon, R.color.accent, 20).apply { (layoutParams as LinearLayout.LayoutParams).marginEnd = ctx.dp(10) })
                addView(ctx.text(label, 15f, R.color.accent, 600))
            }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8) })
        }
        link(ctx.getString(R.string.about_source), REPOSITORY, R.drawable.ic_github)
        link(ctx.getString(R.string.about_release_notes), "$REPOSITORY/releases/tag/v$version")
        link(ctx.getString(R.string.about_license), "$REPOSITORY/blob/main/LICENSE")

        sheet.addView(ctx.muted(ctx.getString(R.string.about_license_note), 12f).apply { gravity = Gravity.CENTER },
            LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(16) })
        sheet.addView(ctx.pill(ctx.getString(R.string.dialog_close), true) { dialog.dismiss() },
            LinearLayout.LayoutParams(-2, -2).apply { topMargin = ctx.dp(14) })

        dialog.setContentView(sheet)
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setLayout((ctx.resources.displayMetrics.widthPixels * 0.88f).toInt().coerceAtMost(ctx.dp(380)), ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        dialog.show()
    }
}
