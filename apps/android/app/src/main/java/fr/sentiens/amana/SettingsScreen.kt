package fr.sentiens.amana

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.provider.DocumentsContract
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.concurrent.thread

/**
 * The account in use (switch to another, log out), and the rest: this phone's key, the system
 * file picker. Logging in is the login page's job ([LoginScreen]). The photo backup has its own tab.
 */
class SettingsScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private val galleryBox = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val accountsBox = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val key = ctx.text("", 12f, R.color.muted).apply { setTextIsSelectable(true); typeface = android.graphics.Typeface.MONOSPACE }
    private val copy: TextView
    private val jobs = JobsCard(act)
    private val localCount = ctx.muted("", 12f).apply { setPadding(0, ctx.dp(6), 0, 0) }
    private val cacheLines = HashMap<CacheSettings.Kind, TextView>()
    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    override val root: View = ScrollView(ctx).apply { addView(column) }

    private val accountHeading = ctx.text("", 22f, display = true)

    /** A group of settings: its heading and what it covers. */
    private fun section(heading: TextView, note: String) = LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(ctx.dp(4), ctx.dp(28), 0, 0)
        addView(heading)
        addView(ctx.muted(note, 13f))
    }

    private fun section(heading: String, note: String) = section(ctx.text(heading, 22f, display = true), note)

    private fun gap() = LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(12) }
    private fun title(s: String) = ctx.text(s, 17f, display = true).apply { setPadding(0, 0, 0, ctx.dp(6)) }
    private fun note(s: String) = ctx.muted(s, 13f).apply { setPadding(0, 0, 0, ctx.dp(8)) }

    init {
        column.addView(ctx.heading(ctx.s(R.string.settings_title)).apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) })

        // --- Accounts ---
        column.addView(ctx.card(
            title(ctx.s(R.string.settings_accounts)),
            note(ctx.s(R.string.settings_accounts_note)),
            accountsBox,
            LinearLayout(ctx).apply { setPadding(0, ctx.dp(12), 0, 0); addView(ctx.pill(ctx.s(R.string.account_add)) { ctx.showLogin(false) }) },
        ), gap())

        // --- The account in use: what the node holds for it ---
        column.addView(section(accountHeading, ctx.s(R.string.settings_account_section_note)))
        // --- Gallery: which spaces have one, and which folders it shows ---
        column.addView(ctx.card(
            title(ctx.s(R.string.settings_gallery_title)),
            note(ctx.s(R.string.settings_gallery_note)),
            galleryBox,
        ), gap())

        // Background work of the node
        column.addView(jobs.root, gap())

        copy = ctx.pill(ctx.s(R.string.settings_key_copy)) {
            (ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("amana key", key.text))
            ctx.toast(ctx.s(R.string.settings_key_copied))
        }
        column.addView(ctx.card(
            title(ctx.s(R.string.settings_key_title)),
            note(ctx.s(R.string.settings_key_note)),
            key,
            LinearLayout(ctx).apply {
                setPadding(0, ctx.dp(12), 0, 0)
                addView(copy)
                addView(ctx.pill(ctx.s(R.string.settings_unlock)) { unlock() }, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = ctx.dp(8) })
            },
        ), gap())

        // --- This phone: the app, whatever the account ---
        column.addView(section(ctx.text(ctx.s(R.string.settings_phone_section), 22f, display = true), ctx.s(R.string.settings_phone_section_note)))
        // --- Photos and storage: the copy on this phone first, the cache of what is downloaded ---
        column.addView(ctx.card(
            title(ctx.s(R.string.settings_storage_title)),
            note(ctx.s(R.string.settings_storage_note)),
            android.widget.Switch(ctx).apply {
                text = ctx.s(R.string.settings_local_use); setTextColor(ctx.col(R.color.text)); textSize = 15f
                isChecked = CacheSettings.useLocal(ctx)
                setOnCheckedChangeListener { _, on -> CacheSettings.setUseLocal(ctx, on) }
            },
            localCount,
            cacheRow(CacheSettings.Kind.ORIGINALS, R.string.settings_cache_originals),
            peopleRow(),
            peopleMarkRow(),
        ), gap())

        column.addView(ctx.card(
            title(ctx.s(R.string.settings_caches_title)),
            note(ctx.s(R.string.settings_caches_note)),
            cacheRow(CacheSettings.Kind.THUMBNAILS, R.string.settings_cache_thumbnails),
            cacheRow(CacheSettings.Kind.PREVIEWS, R.string.settings_cache_previews),
            cacheRow(CacheSettings.Kind.MAPS, R.string.settings_cache_maps),
        ), gap())

        // --- Files app ---
        column.addView(ctx.card(
            title(ctx.s(R.string.settings_files_title)),
            note(ctx.s(R.string.settings_files_note)),
            LinearLayout(ctx).apply {
                addView(ctx.pill(ctx.s(R.string.settings_files_open)) {
                    val uri = DocumentsContract.buildRootUri(AmanaDocumentsProvider.AUTHORITY, AmanaDocumentsProvider.ROOT_ID)
                    runCatching { ctx.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, DocumentsContract.Root.MIME_TYPE_ITEM)) }
                        .onFailure { ctx.toast(ctx.s(R.string.settings_files_failed)) }
                })
            },
        ), gap())

        // --- Security ---
        column.addView(ctx.card(
            title(ctx.s(R.string.security_title)),
            note(ctx.s(when (SecretBox.protection()) {
                SecretBox.STRONGBOX -> R.string.security_key_hardware_strongbox
                SecretBox.TEE -> R.string.security_key_hardware_tee
                else -> R.string.security_key_software
            })),
        ), gap())
    }

    private fun cacheName(kind: CacheSettings.Kind) = ctx.s(when (kind) {
        CacheSettings.Kind.ORIGINALS -> R.string.settings_cache_originals
        CacheSettings.Kind.THUMBNAILS -> R.string.settings_cache_thumbnails
        CacheSettings.Kind.PREVIEWS -> R.string.settings_cache_previews
        CacheSettings.Kind.MAPS -> R.string.settings_cache_maps
    })

    /** One cache: what it holds and how far it may grow (a tap changes it), and a button to empty it. */
    /** One line for each space: whether its gallery is on and what it shows; a tap changes it. */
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

    /** How many persons the gallery shows at most. */
    private fun peopleRow(): View {
        val line = ctx.muted("", 12f)
        fun show() { line.text = ctx.s(R.string.settings_people_limit_value, PeopleSettings.limit(ctx)) }
        show()
        return LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, ctx.dp(8), 0, ctx.dp(8))
            addView(ctx.text(ctx.s(R.string.settings_people_limit), 15f))
            addView(line)
            setOnClickListener {
                ctx.menu(ctx.s(R.string.settings_people_limit), PeopleSettings.choices.map { n ->
                    n.toString() + (if (n == PeopleSettings.limit(ctx)) "  ✓" else "") to { PeopleSettings.setLimit(ctx, n); show() }
                })
            }
        }
    }

    /** How the face shows in the pictures of a person. */
    private fun peopleMarkRow(): View {
        val names = listOf(
            PeopleSettings.MARK_NONE to R.string.settings_people_mark_none,
            PeopleSettings.MARK_FRAME to R.string.settings_people_mark_frame,
            PeopleSettings.MARK_FADE to R.string.settings_people_mark_fade,
        )
        val line = ctx.muted("", 12f)
        fun show() { line.text = ctx.s(names.first { it.first == PeopleSettings.mark(ctx) }.second) }
        show()
        return LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, ctx.dp(8), 0, ctx.dp(8))
            addView(ctx.text(ctx.s(R.string.settings_people_mark), 15f))
            addView(line)
            setOnClickListener {
                ctx.menu(ctx.s(R.string.settings_people_mark), names.map { (m, label) ->
                    ctx.s(label) + (if (m == PeopleSettings.mark(ctx)) "  ✓" else "") to { PeopleSettings.setMark(ctx, m); show() }
                })
            }
        }
    }

    private fun cacheRow(kind: CacheSettings.Kind, name: Int): View {
        val line = ctx.muted("", 12f).also { cacheLines[kind] = it }
        return LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = android.view.Gravity.CENTER_VERTICAL
            setPadding(0, ctx.dp(8), 0, ctx.dp(8))
            addView(LinearLayout(ctx).apply {
                orientation = LinearLayout.VERTICAL
                addView(ctx.text(ctx.s(name), 15f))
                addView(line)
                setOnClickListener {
                    ctx.menu(ctx.s(R.string.settings_cache_limit_title, cacheName(kind)), kind.choices.map { mb ->
                        CacheSettings.label(mb) + (if (mb * 1024 * 1024 == CacheSettings.limit(ctx, kind)) "  ✓" else "") to {
                            CacheSettings.setLimit(ctx, kind, mb); drawCaches()
                        }
                    })
                }
            }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(ctx.pill(ctx.s(R.string.settings_cache_clear)) {
                CacheSettings.clear(ctx, kind); ctx.toast(ctx.s(R.string.settings_cache_cleared)); drawCaches()
            })
        }
    }

    /** The size of each cache (walking the folders: off the screen's thread). */
    private fun drawCaches() {
        val account = Accounts.activeId(ctx)
        thread {
            val used = CacheSettings.Kind.values().associateWith { CacheSettings.used(ctx, it) }
            val matched = LocalCopies.count(ctx, account)
            ctx.runOnUiThread {
                cacheLines.forEach { (kind, view) ->
                    view.text = ctx.s(R.string.settings_cache_line, size(used[kind] ?: 0), CacheSettings.label(CacheSettings.limit(ctx, kind) / (1024 * 1024)))
                }
                localCount.text = ctx.s(R.string.settings_local_count, matched)
            }
        }
    }

    private fun draw() {
        val active = Accounts.active(ctx) ?: return
        accountHeading.text = ctx.s(R.string.settings_account_section, active.name)
        accountsBox.removeAllViews()
        Accounts.list(ctx).forEach { a ->
            accountsBox.addView(LinearLayout(ctx).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = android.view.Gravity.CENTER_VERTICAL
                background = ctx.shape(ctx.col(R.color.bg), 12, ctx.col(if (a.id == active.id) R.color.accent else R.color.line))
                setPadding(ctx.dp(12), ctx.dp(10), ctx.dp(12), ctx.dp(10))
                addView(ctx.avatar(a.name, 34))
                addView(LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(ctx.text(a.name, 15f))
                    addView(ctx.muted(
                        ctx.s(if (PhotoSettings(ctx, a.id).enabled) R.string.settings_backup_on else R.string.settings_backup_off).let {
                        if (a.id == active.id) ctx.s(R.string.settings_account_in_use, it) else it.replaceFirstChar { c -> c.uppercase() }
                    },
                        12f,
                    ))
                }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(12) })
                addView(ctx.text(ctx.s(R.string.settings_log_out), 13f, R.color.accent).apply {
                    setPadding(ctx.dp(10), ctx.dp(8), ctx.dp(4), ctx.dp(8))
                    setOnClickListener { ctx.logout(a) }
                })
                if (a.id != active.id) setOnClickListener { Accounts.setActive(ctx, a.id); ctx.accountChanged() }
            }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(6) })
        }
        key.text = ""
        thread {
            val k = runCatching { Config.deviceKey(ctx, active) }
            ctx.runOnUiThread {
                key.text = k.getOrElse { it.message ?: "error" }
                copy.isEnabled = k.isSuccess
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

    override fun onShow() { draw(); drawCaches(); drawGallery(); jobs.start() }

    override fun onHide() = jobs.stop()
}
