package fr.sentiens.amana

import fr.sentiens.amana.backup.*
import fr.sentiens.amana.core.*
import fr.sentiens.amana.files.*
import fr.sentiens.amana.gallery.*
import fr.sentiens.amana.ui.*
import android.content.Intent
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.LinearLayout
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.OnBackPressedCallback
import androidx.core.view.ViewCompat
import androidx.lifecycle.ViewModelProvider
import androidx.core.view.WindowInsetsCompat

/** Files, Gallery and Backup, in the look of the web interface; the account menu (top right) holds the rest. */
class MainActivity : ComponentActivity() {
    private lateinit var screens: List<Screen>
    private lateinit var tabs: List<LinearLayout>
    private lateinit var bar: LinearLayout
    private lateinit var topBar: LinearLayout
    private lateinit var chip: LinearLayout
    private val login by lazy { LoginScreen(this) }
    private val vm by lazy { ViewModelProvider(this)[MainViewModel::class.java] }
    private var loggingIn: Boolean
        get() = vm.loggingIn
        set(v) { vm.loggingIn = v }
    private lateinit var rootView: View
    private var insetTop = 0
    private val content by lazy { FrameLayout(this) }
    private var current = -1
    /** The full-screen viewer, if open: closed with the activity, or its window would leak. */
    var viewer: android.app.Dialog? = null

    // What was asked of another screen of the system (a file picker, the QR scanner), and what to
    // do with its answer.
    private var pendingResult: ((ActivityResult) -> Unit)? = null
    private val launcher = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
        val then = pendingResult
        pendingResult = null
        then?.invoke(r)
    }
    private val photoAccess = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        screens.filterIsInstance<BackupScreen>().forEach { it.permissionAnswered() }
    }

    /** Starts another screen of the system, and gives its answer to `then`. */
    fun launch(intent: Intent, then: (ActivityResult) -> Unit) {
        pendingResult = then
        launcher.launch(intent)
    }

    /** Asks for the photos and videos of the phone (the backup reads them). */
    fun requestPhotoAccess() = photoAccess.launch(PhotoSync.permissions())

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        PhotoSync.applyAll(this) // every account's backup is scheduled again
        screens = buildScreens()
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                when {
                    loggingIn -> login.onBack()
                    current >= 0 && screens[current].onBack() -> Unit
                    else -> finish()
                }
            }
        })
        val labels = listOf(
            s(R.string.tab_files) to R.drawable.ic_folder, s(R.string.tab_photos) to R.drawable.ic_image,
            s(R.string.tab_backup) to R.drawable.ic_sync,
        )

        bar = LinearLayout(this).apply {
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
        // The top bar: the brand on the left, the account in use on the right (a tap opens the accounts).
        topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(8), dp(12), dp(0))
            addView(android.widget.ImageView(context).apply {
                setImageResource(R.drawable.logo_horizontal); adjustViewBounds = true; contentDescription = s(R.string.app_name)
                setOnClickListener { about() }
            }, LinearLayout.LayoutParams(dp(84), -2))
            addView(View(context), LinearLayout.LayoutParams(0, 0, 1f))
            chip = LinearLayout(context)
            chip.orientation = LinearLayout.HORIZONTAL
            chip.gravity = Gravity.CENTER_VERTICAL
            chip.background = pressable(0, 20)
            chip.setPadding(dp(4), dp(4), dp(10), dp(4))
            chip.setOnClickListener { AccountSheet(this@MainActivity).show() }
            addView(chip)
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(col(R.color.bg))
            addView(topBar, LinearLayout.LayoutParams(-1, -2))
            addView(content, LinearLayout.LayoutParams(-1, 0, 1f))
            addView(bar, LinearLayout.LayoutParams(-1, -2))
        }
        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val b = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            insetTop = b.top
            val keyboard = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
            // The login page lifts above the keyboard, so that its button stays in view.
            v.setPadding(b.left, if (loggingIn) 0 else b.top, b.right, if (loggingIn) keyboard else 0)
            login.insetTop(if (loggingIn) b.top else 0)
            login.keyboard(loggingIn && keyboard > 0)
            bar.setPadding(0, 0, 0, b.bottom)
            WindowInsetsCompat.CONSUMED
        }
        rootView = root
        setContentView(root)
        when {
            Accounts.list(this).isEmpty() -> showLogin(true)
            loggingIn -> showLogin(vm.loginRequired)
            else -> show(vm.tab.coerceIn(screens.indices))
        }
    }

    private fun buildScreens(): List<Screen> =
        listOf(FilesScreen(this), PhotosScreen(this), BackupScreen(this))

    /** The account in the top bar: its first letter and its name. */
    private fun drawChip() {
        chip.removeAllViews()
        val a = Accounts.active(this) ?: return
        chip.contentDescription = s(R.string.account_chip_description, a.name) + NodeLink.status.detail.let { if (it.isEmpty()) "" else ". $it" }
        chip.addView(avatarWithLink(a.name, 30, NodeLink.status.state))
        chip.addView(text(a.name, 13f).apply { maxWidth = dp(120); maxLines = 1; ellipsize = android.text.TextUtils.TruncateAt.END; setPadding(dp(8), 0, dp(2), 0) })
        chip.addView(muted("▾", 12f))
    }

    /**
     * Another account is in use (or the one in use left): the screens start again from nothing,
     * on the tab that was open, so that nothing of the previous account stays on them.
     */
    fun accountChanged() {
        Node.reset()
        NodeLink.reset(this)
        rebuildScreens()
    }

    /** Another space was chosen for the account: every screen starts again on it. */
    fun spaceChanged() = rebuildScreens()

    private fun rebuildScreens() {
        val tab = current.coerceAtLeast(0)
        screens.forEach { it.onHide() }
        screens = buildScreens()
        current = -1
        if (Accounts.list(this).isEmpty()) showLogin(true) else show(tab)
    }

    /** Logs out of an account: the node is told, then the phone forgets it. Its backup stops with it. */
    /** The version of the app, shown when the logo is tapped. */
    private fun about() {
        val version = packageManager.getPackageInfo(packageName, 0).versionName.orEmpty()
        android.app.AlertDialog.Builder(this, R.style.Theme_Amana_Dialog)
            .setTitle(R.string.app_name)
            .setMessage(s(R.string.about_version, version))
            .setPositiveButton(R.string.dialog_ok, null).show()
    }

    fun logout(a: Account) {
        confirm(s(R.string.logout_title, a.name), s(R.string.logout_message), s(R.string.logout_action)) {
            toast(s(R.string.logout_busy))
            Background.io.execute {
                val r = runCatching { Config.logout(this, a, false) }
                runOnUiThread {
                    if (r.isSuccess) loggedOut()
                    else confirm(
                        s(R.string.logout_unanswered_title),
                        s(R.string.logout_unanswered_message, Node.message(r.exceptionOrNull()!!)),
                        s(R.string.logout_anyway),
                    ) { Background.io.execute { runCatching { Config.logout(this, a, true) }; runOnUiThread { loggedOut() } } }
                }
            }
        }
    }

    private fun loggedOut() { toast(s(R.string.logout_done)); accountChanged() }

    /** The tab on screen reads again what it shows (after a setting it depends on was changed). */
    fun refresh() = show(vm.tab.coerceIn(screens.indices))

    fun show(i: Int) {
        // Nothing to show without an account: the phone has to log in first.
        if (Accounts.list(this).isEmpty()) { showLogin(true); return }
        if (loggingIn) { closeLogin(false, i); return }
        if (i == current) { screens[i].onShow(); return }
        if (current >= 0) screens[current].onHide()
        current = i
        vm.tab = i
        content.removeAllViews()
        content.addView(screens[i].root, FrameLayout.LayoutParams(-1, -1))
        tabs.forEachIndexed { t, view ->
            val on = t == i
            view.findViewById<android.widget.ImageView>(1).setColorFilter(col(if (on) R.color.accent else R.color.muted))
            view.findViewById<android.widget.TextView>(2).setTextColor(col(if (on) R.color.accent else R.color.muted))
        }
        drawChip()
        screens[i].onShow()
    }

    /** The login page, full screen: `required` when there is no account to go back to. */
    fun showLogin(required: Boolean) {
        if (current >= 0) screens[current].onHide()
        current = -1
        loggingIn = true
        vm.loginRequired = required
        bar.visibility = View.GONE
        topBar.visibility = View.GONE
        rootView.setPadding(rootView.paddingLeft, 0, rootView.paddingRight, 0)
        login.insetTop(insetTop)
        login.open(required)
        content.removeAllViews()
        content.addView(login.root, FrameLayout.LayoutParams(-1, -1))
    }

    /** Leaves the login page for a tab (the first one, by default). */
    fun closeLogin(changed: Boolean = false, tab: Int = 0) {
        loggingIn = false
        bar.visibility = View.VISIBLE
        topBar.visibility = View.VISIBLE
        rootView.setPadding(rootView.paddingLeft, insetTop, rootView.paddingRight, 0)
        login.insetTop(0)
        if (Accounts.list(this).isEmpty()) { showLogin(true); return }
        if (changed) { accountChanged(); return }
        current = -1
        show(tab)
    }

    private val linkChanged: () -> Unit = { runOnUiThread { if (!loggingIn) drawChip() } }

    override fun onStart() {
        super.onStart()
        NodeLink.listen(linkChanged)
        if (Accounts.list(this).isNotEmpty()) NodeLink.start(this)
    }

    override fun onStop() {
        NodeLink.unlisten(linkChanged)
        NodeLink.stop()
        super.onStop()
    }

    override fun onDestroy() {
        screens.forEach { it.onHide() }
        viewer?.dismiss()
        super.onDestroy()
    }

    companion object {
        /** Index of the Backup tab. */
        const val BACKUP = 2
    }
}
