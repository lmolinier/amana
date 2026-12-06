package fr.sentiens.amana

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.LinearLayout
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

/** Files, Photos, Backup and Settings, in the look of the web interface. */
class MainActivity : Activity() {
    private lateinit var screens: List<Screen>
    private lateinit var tabs: List<LinearLayout>
    private val content by lazy { FrameLayout(this) }
    private var current = -1
    /** The full-screen viewer, if open: closed with the activity, or its window would leak. */
    var viewer: android.app.Dialog? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        screens = listOf(FilesScreen(this), PhotosScreen(this), BackupScreen(this), SettingsScreen(this))
        val labels = listOf(
            "Files" to R.drawable.ic_folder, "Photos" to R.drawable.ic_image,
            "Backup" to R.drawable.ic_sync, "Settings" to R.drawable.ic_settings,
        )

        val bar = LinearLayout(this).apply {
            background = shape(col(R.color.panel), 0)
            elevation = dp(4).toFloat()
        }
        tabs = labels.mapIndexed { i, (label, icon) ->
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER
                setPadding(0, dp(8), 0, dp(8))
                addView(icon(icon, R.color.muted, 24).apply { id = 1 })
                addView(muted(label, 11f).apply { id = 2; gravity = Gravity.CENTER; setPadding(0, dp(2), 0, 0) })
                setOnClickListener { show(i) }
                bar.addView(this, LinearLayout.LayoutParams(0, -2, 1f))
            }
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(col(R.color.bg))
            addView(content, LinearLayout.LayoutParams(-1, 0, 1f))
            addView(bar, LinearLayout.LayoutParams(-1, -2))
        }
        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val b = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            v.setPadding(b.left, b.top, b.right, 0)
            bar.setPadding(0, 0, 0, b.bottom)
            WindowInsetsCompat.CONSUMED
        }
        setContentView(root)
        show(if (Config.loadTicket(this) == null) SETTINGS else savedInstanceState?.getInt("tab", 0) ?: 0)
    }

    fun show(i: Int) {
        if (i == current) { screens[i].onShow(); return }
        if (current >= 0) screens[current].onHide()
        current = i
        content.removeAllViews()
        content.addView(screens[i].root, FrameLayout.LayoutParams(-1, -1))
        tabs.forEachIndexed { t, view ->
            val on = t == i
            view.findViewById<android.widget.ImageView>(1).setColorFilter(col(if (on) R.color.accent else R.color.muted))
            view.findViewById<android.widget.TextView>(2).setTextColor(col(if (on) R.color.accent else R.color.muted))
        }
        screens[i].onShow()
    }

    override fun onDestroy() {
        screens.forEach { it.onHide() }
        viewer?.dismiss()
        super.onDestroy()
    }

    companion object {
        /** Index of the Settings tab, where the connection is made. */
        const val SETTINGS = 3
    }

    override fun onSaveInstanceState(outState: Bundle) { super.onSaveInstanceState(outState); outState.putInt("tab", current) }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (current >= 0 && screens[current].onBack()) return
        @Suppress("DEPRECATION") super.onBackPressed()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        screens.filterIsInstance<BackupScreen>().forEach { it.permissionAnswered() }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        screens.forEach { it.onResult(requestCode, resultCode, data) }
    }
}
