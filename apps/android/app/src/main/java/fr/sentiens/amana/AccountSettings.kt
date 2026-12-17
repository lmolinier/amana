package fr.sentiens.amana

import android.app.Dialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.view.View
import android.view.Gravity
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.concurrent.thread

/**
 * What belongs to the account in use, on a page opened by the settings button of its card in the
 * account menu: which galleries it has and what they show, the work of its node, this phone's key for it. What is the app's own,
 * the same for every account, is in the Settings tab ([SettingsScreen]).
 */
class AccountSettings(private val ctx: MainActivity) {
    private val galleryBox = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val key = ctx.text("", 12f, R.color.muted).apply { setTextIsSelectable(true); typeface = android.graphics.Typeface.MONOSPACE }
    private val copy: TextView = ctx.pill(ctx.s(R.string.settings_key_copy)) {
        (ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("amana key", key.text))
        ctx.toast(ctx.s(R.string.settings_key_copied))
    }
    private val jobs = JobsCard(ctx)

    private val blocks: View = LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL
        addView(ctx.card(
            ctx.cardTitle(ctx.s(R.string.settings_gallery_title)),
            ctx.cardNote(ctx.s(R.string.settings_gallery_note)),
            galleryBox,
        ), ctx.cardGap())
        addView(jobs.root, ctx.cardGap())
        addView(ctx.card(
            ctx.cardTitle(ctx.s(R.string.settings_key_title)),
            ctx.cardNote(ctx.s(R.string.settings_key_note)),
            key,
            LinearLayout(ctx).apply {
                setPadding(0, ctx.dp(12), 0, 0)
                addView(copy)
                addView(ctx.pill(ctx.s(R.string.settings_unlock)) { unlock() }, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = ctx.dp(8) })
            },
        ), ctx.cardGap())
    }

    /** The page, over the app: the account's name, then its settings. Closing it makes the tab below read again what it shows. */
    fun show() {
        val account = Accounts.active(ctx) ?: return
        val dialog = Dialog(ctx, android.R.style.Theme_Black_NoTitleBar)
        val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(8), ctx.dp(16), ctx.dp(32)) }
        column.addView(LinearLayout(ctx).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(ctx.iconButton(R.drawable.ic_close) { dialog.dismiss() })
            addView(ctx.avatar(account.name, 34), LinearLayout.LayoutParams(ctx.dp(34), ctx.dp(34)).apply { leftMargin = ctx.dp(4) })
            addView(ctx.heading(ctx.s(R.string.settings_account_section, account.name)).apply { setPadding(ctx.dp(12), 0, 0, 0) })
        })
        column.addView(ctx.muted(ctx.s(R.string.settings_account_section_note), 13f).apply { setPadding(ctx.dp(4), ctx.dp(4), 0, 0) })
        column.addView(blocks)
        dialog.setContentView(ScrollView(ctx).apply {
            setBackgroundColor(ctx.col(R.color.bg))
            fitsSystemWindows = true
            addView(column)
        }, ViewGroup.LayoutParams(-1, -1))
        dialog.window?.apply {
            setBackgroundDrawable(android.graphics.drawable.ColorDrawable(ctx.col(R.color.bg)))
            @Suppress("DEPRECATION") statusBarColor = ctx.col(R.color.bg)
            @Suppress("DEPRECATION") navigationBarColor = ctx.col(R.color.bg)
        }
        dialog.setOnDismissListener { jobs.stop(); ctx.refresh() }
        drawGallery(); drawKey(account); jobs.start()
        dialog.show()
    }

    private fun drawKey(account: Account) {
        key.text = ""
        thread {
            val k = runCatching { Config.deviceKey(ctx, account) }
            ctx.runOnUiThread {
                key.text = k.getOrElse { it.message ?: "error" }
                copy.isEnabled = k.isSuccess
            }
        }
    }

    private fun drawGallery() {
        val account = Accounts.activeId(ctx)
        if (Config.loadTicket(ctx) == null) { galleryBox.removeAllViews(); return }
        Node.async(ctx, { c -> c.spaces().map { it.name } }) { r ->
            galleryBox.removeAllViews()
            r.onFailure { galleryBox.addView(ctx.muted(ctx.s(R.string.settings_gallery_unreachable), 13f)) }
            r.onSuccess { names -> names.forEach { galleryBox.addView(galleryRow(account, it)) } }
        }
    }

    private fun galleryRow(account: String, space: String): View {
        val line = ctx.muted("", 12f)
        var refresh: () -> Unit = {}
        val folder = ctx.iconButton(R.drawable.ic_folder, R.color.accent) { chooseFolders(account, space) { refresh() } }
        val toggle = android.widget.Switch(ctx)
        fun show() {
            val on = GallerySettings.isOn(ctx, account, space)
            val folders = GallerySettings.folders(ctx, account, space)
            line.text = when {
                !on -> ctx.s(R.string.settings_gallery_off)
                folders.isEmpty() -> ctx.s(R.string.settings_gallery_all)
                else -> ctx.resources.getQuantityString(R.plurals.settings_gallery_folders, folders.size, folders.size)
            }
            folder.visibility = if (on) View.VISIBLE else View.GONE
            if (toggle.isChecked != on) toggle.isChecked = on
        }
        refresh = ::show
        toggle.isChecked = GallerySettings.isOn(ctx, account, space)
        toggle.setOnCheckedChangeListener { _, on -> GallerySettings.setOn(ctx, account, space, on); show() }
        show()
        return LinearLayout(ctx).apply {
            gravity = android.view.Gravity.CENTER_VERTICAL
            setPadding(0, ctx.dp(6), 0, ctx.dp(6))
            addView(LinearLayout(ctx).apply {
                orientation = LinearLayout.VERTICAL
                addView(ctx.text(space, 15f))
                addView(line)
            }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(folder, LinearLayout.LayoutParams(ctx.dp(40), ctx.dp(40)).apply { rightMargin = ctx.dp(8) })
            addView(toggle)
        }
    }

    /**
     * The folders of a space as a tree of cards like those of the backup: a few of the pictures, how
     * many, an arrow to open the subfolders and an eye to show the folder in the gallery or hide it,
     * with what is inside it. All shown is the same as no choice: folders that appear later are
     * shown too.
     */
    private fun chooseFolders(account: String, space: String, done: () -> Unit) {
        Node.async(ctx, { c -> GallerySettings.foldersOf(Library.cachedPhotos(ctx, account, space) ?: Library.photos(c, space).also { Library.storePhotos(ctx, account, space, it) }) }) { r ->
            r.onFailure { ctx.toast(Node.message(it)) }
            r.onSuccess { all ->
                if (all.isEmpty()) { ctx.toast(ctx.s(R.string.settings_gallery_none)); return@onSuccess }
                val own = all.toMap()
                val dirs = all.map { it.first }
                val on = (GallerySettings.folders(ctx, account, space).takeIf { it.isNotEmpty() } ?: dirs.toSet()).toMutableSet()
                // Every folder on the way to a picture is in the tree, with or without pictures of its own.
                val nodes = sortedSetOf<String>()
                for (d in dirs) { var x = d; while (true) { nodes.add(x); if (x.isEmpty()) break; x = x.substringBeforeLast('/', "") } }
                nodes.remove("")
                if ("" in own) nodes.add("")
                fun below(n: String) = dirs.filter { if (n.isEmpty()) it.isEmpty() else it == n || it.startsWith("$n/") }
                fun parent(n: String) = n.substringBeforeLast('/', "")
                fun depth(n: String) = if (n.isEmpty()) 0 else n.count { it == '/' }
                val open = mutableSetOf<String>()
                fun visible(n: String): Boolean { var x = n; while (x.contains('/')) { x = parent(x); if (x !in open) return false }; return true }
                val box = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(12), ctx.dp(16), ctx.dp(16)) }
                val cell = (ctx.resources.displayMetrics.widthPixels - ctx.dp(32 + 36 + 18 + 24 + 16 * 3)) / 4
                lateinit var render: () -> Unit
                fun card(n: String): View {
                    val pics = own[n].orEmpty()
                    val subs = below(n)
                    val children = nodes.any { it != n && it.startsWith("$n/") && n.isNotEmpty() }
                    val total = subs.sumOf { own[it]?.size ?: 0 }
                    val eye = ImageView(ctx).apply { scaleType = ImageView.ScaleType.CENTER_INSIDE; setPadding(ctx.dp(8), ctx.dp(8), ctx.dp(8), ctx.dp(8)) }
                    val state = ctx.muted("", 13f)
                    val strip = LinearLayout(ctx).apply { setPadding(0, ctx.dp(10), 0, 0) }
                    pics.take(4).forEach { p ->
                        strip.addView(FrameLayout(ctx).apply {
                            background = ctx.shape(ctx.col(R.color.panel2), 8)
                            clipToOutline = true
                            addView(ImageView(ctx).apply { scaleType = ImageView.ScaleType.CENTER_CROP; Thumbs.load(ctx, space, p.stem, this, null, 240) }, FrameLayout.LayoutParams(-1, -1))
                            if (p.video) addView(ctx.icon(R.drawable.ic_play, R.color.accent_on, 20), FrameLayout.LayoutParams(ctx.dp(20), ctx.dp(20), android.view.Gravity.CENTER))
                        }, LinearLayout.LayoutParams(cell, cell).apply { rightMargin = ctx.dp(6) })
                    }
                    val arrow = ctx.text(if (n in open) "▾" else "▸", 18f, R.color.muted).apply { gravity = android.view.Gravity.CENTER; setPadding(0, 0, ctx.dp(10), 0) }
                    val name = n.substringAfterLast('/').ifEmpty { ctx.s(R.string.settings_gallery_root) }
                    val card = ctx.card(
                        LinearLayout(ctx).apply {
                            gravity = android.view.Gravity.CENTER_VERTICAL
                            if (children) addView(arrow, LinearLayout.LayoutParams(ctx.dp(28), -2))
                            addView(LinearLayout(ctx).apply {
                                orientation = LinearLayout.VERTICAL
                                addView(ctx.text(name, 16f, display = true))
                                addView(state)
                            }, LinearLayout.LayoutParams(0, -2, 1f))
                            addView(eye, LinearLayout.LayoutParams(ctx.dp(44), ctx.dp(44)))
                        },
                        *(if (pics.isEmpty()) emptyArray() else arrayOf(strip)),
                    )
                    val shown = subs.count { it in on }
                    val yes = shown == subs.size
                    val none = shown == 0
                    eye.setImageResource(if (none) R.drawable.ic_eye_off else R.drawable.ic_eye)
                    eye.setColorFilter(ctx.col(if (none) R.color.muted else R.color.accent))
                    eye.alpha = if (yes || none) 1f else 0.55f
                    eye.background = ctx.shape(ctx.col(if (none) R.color.panel2 else R.color.accent_soft), 22)
                    state.text = ctx.resources.getQuantityString(R.plurals.settings_gallery_pictures, total, total) + " · " +
                        ctx.s(if (yes) R.string.settings_gallery_shown else if (none) R.string.settings_gallery_hidden else R.string.settings_gallery_partial)
                    strip.alpha = if (none) 0.4f else 1f
                    // The eye shows or hides the folder and what is in it; the rest of the card opens the subfolders.
                    eye.setOnClickListener {
                        val next = on.toMutableSet().apply { if (yes) removeAll(subs.toSet()) else addAll(subs) }
                        if (next.isEmpty()) { ctx.toast(ctx.s(R.string.settings_gallery_none_left)); return@setOnClickListener }
                        on.clear(); on.addAll(next)
                        GallerySettings.setFolders(ctx, account, space, if (on.size == dirs.size) emptySet() else on)
                        done(); render()
                    }
                    if (children) card.setOnClickListener { if (!open.remove(n)) open.add(n); render() }
                    return card
                }
                render = {
                    box.removeAllViews()
                    box.addView(ctx.muted(ctx.s(R.string.settings_gallery_folders_hint), 13f).apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(6)) })
                    for (n in nodes) if (visible(n)) box.addView(card(n), LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8); leftMargin = ctx.dp(16) * depth(n) })
                }
                render()
                android.app.AlertDialog.Builder(ctx, R.style.Theme_Amana_Dialog)
                    .setTitle(ctx.s(R.string.settings_gallery_choose_title, space))
                    .setView(ScrollView(ctx).apply { addView(box) })
                    .setPositiveButton(R.string.settings_gallery_close, null)
                    .show()
            }
        }
    }

    private fun unlock() {
        val a = Accounts.active(ctx) ?: return
        ctx.askPassphrase(ctx.s(R.string.settings_unlock_title, a.name), ctx.s(R.string.settings_unlock_message), ctx.s(R.string.settings_unlock_action)) { pass ->
            ctx.toast(ctx.s(R.string.settings_unlocking))
            thread {
                val r = runCatching { Config.unlock(ctx, a, pass) }
                ctx.runOnUiThread { ctx.toast(r.fold({ ctx.s(R.string.settings_unlocked) }, { ctx.s(R.string.settings_unlock_failed, Node.message(it)) })) }
            }
        }
    }
}
