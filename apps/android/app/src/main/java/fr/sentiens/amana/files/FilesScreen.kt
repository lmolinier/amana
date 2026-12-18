package fr.sentiens.amana.files

import fr.sentiens.amana.core.*
import fr.sentiens.amana.gallery.*
import fr.sentiens.amana.*
import fr.sentiens.amana.ui.*
import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.LinearLayout
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import java.io.File
import uniffi.amana_ffi.EntryInfo

/** The files of the node's spaces: browse, open, upload, rename, delete. */
class FilesScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private var spaces: List<String> = emptyList()
    private var space: String? = null
    private var path = ""
    private var raw: List<EntryInfo> = emptyList()
    private var entries: List<EntryInfo> = emptyList()
    private var error: String? = null
    private var loading = false
    private var generation = 0
    private var sort = Sort.NAME
    private var descending = false

    private enum class Sort { NAME, DATE, SIZE }

    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val list = RecyclerView(ctx).apply { layoutManager = LinearLayoutManager(ctx); clipToPadding = false; setPadding(0, 0, 0, ctx.dp(24)) }
    private val rows = Rows<EntryInfo>(::row, ::bindRow)
    override val root: View = column

    init { list.adapter = rows; list.onPullDown { load(true) } }

    override fun onShow() = load()

    override fun onBack(): Boolean {
        if (path.isEmpty()) return false
        path = path.substringBeforeLast('/', "")
        load()
        return true
    }

    /** What is on screen comes from the last listing kept on the phone, not from the node (yet). */
    private var fromPhone = false
    /** The names of the spaces are those kept on the phone: the node is asked for them again. */
    private var spacesFromPhone = false

    private fun load(refreshSpaces: Boolean = false) {
        if (!Accounts.hasActive(ctx)) { draw(); return }
        loading = true
        val account = Accounts.activeId(ctx)
        // The last listing is shown at once; the node's answer replaces it when it comes.
        if (spaces.isEmpty()) FileListings.readSpaces(ctx, account)?.let { names ->
            spaces = names; spacesFromPhone = true; if (space == null) space = CurrentSpace.get(ctx, account)?.takeIf { it in names } ?: names.firstOrNull()
        }
        val shown = space
        if (shown != null && listed != (shown to path)) {
            FileListings.read(ctx, account, shown, path)?.let {
                raw = it.filter { e -> !(path.isEmpty() && isReserved(e.name)) }; entries = sorted(raw); fromPhone = true; listed = shown to path
            }
        }
        val wanted = space ?: CurrentSpace.get(ctx, account)
        val where = path
        val mine = ++generation
        Node.async(ctx, { c ->
            val all = if (refreshSpaces || spaces.isEmpty() || spacesFromPhone) c.spaces().map { it.name } else spaces
            val use = wanted?.takeIf { it in all } ?: all.firstOrNull()
            Triple(all, use, if (use != null) c.list(use, where) else emptyList())
        }) { r ->
            if (mine != generation) return@async // a newer listing was asked for meanwhile
            loading = false
            r.onSuccess { (all, use, list) ->
                spaces = all; if (use != space) path = ""; space = use; error = null
                raw = list.filter { !(path.isEmpty() && isReserved(it.name)) }
                entries = sorted(raw)
                fromPhone = false; spacesFromPhone = false
                listed = use to path
                if (use != null) { FileListings.write(ctx, account, use, where, list); FileListings.writeSpaces(ctx, account, all); CurrentSpace.set(ctx, account, use) }
                learnPictures()
            }.onFailure {
                // The node does not answer: what the phone kept stays on screen, the link says why.
                if (fromPhone && entries.isNotEmpty()) NodeLink.check() else { error = Node.message(it); entries = emptyList(); fromPhone = false }
            }
            draw()
        }
        draw()
    }

    /** The (space, folder) the entries on screen belong to. */
    private var listed: Pair<String?, String>? = null

    private fun draw() {
        column.removeAllViews()
        val head = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(20), ctx.dp(18), ctx.dp(20), ctx.dp(8)) }
        val title = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        title.addView(ctx.heading(ctx.s(R.string.tab_files)), LinearLayout.LayoutParams(0, -2, 1f))
        if (space != null) title.addView(ctx.iconButton(R.drawable.ic_plus, R.color.accent) { addMenu() })
        head.addView(title)
        // At the top of the space there is nothing to go back to: the path shows from the first folder on.
        if (space != null && path.isNotEmpty()) head.addView(breadcrumb(), LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8) })
        column.addView(head)

        when {
            !Accounts.hasActive(ctx) -> column.addView(ctx.empty(R.drawable.ic_folder, ctx.s(R.string.files_no_account_title), ctx.s(R.string.files_no_account_hint),
                ctx.pill(ctx.s(R.string.login_button), true) { act.showLogin(false) }))
            error != null -> column.addView(ctx.empty(R.drawable.ic_info, ctx.s(R.string.files_unreachable_title), error!!,
                ctx.pill(ctx.s(R.string.files_try_again), true) { load(true) }))
            space == null -> column.addView(if (loading) ctx.loadingView().apply { layoutParams = LinearLayout.LayoutParams(-1, 0, 1f) }
                else ctx.empty(R.drawable.ic_folder, ctx.s(R.string.files_no_space_title), ctx.s(R.string.files_no_space_hint),
                    ctx.pill(ctx.s(R.string.files_create_space), true) { newSpace() }))
            entries.isEmpty() && !loading -> column.addView(ctx.empty(R.drawable.ic_folder, ctx.s(R.string.files_empty_title), ctx.s(R.string.files_empty_hint)))
            else -> {
                rows.items = entries
                column.addView(toolbar())
                column.addView(list, LinearLayout.LayoutParams(-1, 0, 1f))
            }
        }
    }

    /** The pictures of the space by path, with their hashes: what tells which thumbnail is a file's. */
    private var known: Map<String, Photo> = emptyMap()
    private var knownSpace: String? = null
    private var knownAt = 0L

    private fun learnPictures() {
        val s = space ?: return
        val pics = entries.filter { !it.isDir && isPicture(it.name) }
        if (pics.isEmpty()) return
        val account = Accounts.activeId(ctx)
        if (knownSpace != s) { known = emptyMap(); knownSpace = s; knownAt = 0 }
        if (pics.all { known.containsKey(child(it.name)) } || System.currentTimeMillis() - knownAt < 60_000) return
        knownAt = System.currentTimeMillis()
        Node.async(ctx, { c ->
            val list = Library.cachedPhotos(ctx, account, s)?.takeIf { l -> pics.all { p -> l.any { it.path == child(p.name) } } }
                ?: Library.photos(c, s).also { Library.storePhotos(ctx, account, s, it) }
            list.associateBy { it.path }
        }) { r ->
            r.onSuccess { if (knownSpace == s) { known = it; rows.notifyDataSetChanged() } }
        }
    }

    private fun sorted(list: List<EntryInfo>): List<EntryInfo> {
        val by: Comparator<EntryInfo> = when (sort) {
            Sort.NAME -> compareBy { it.name.lowercase() }
            Sort.DATE -> compareBy { it.modified.toLong() }
            Sort.SIZE -> compareBy { it.size.toLong() }
        }
        return list.sortedWith(compareByDescending<EntryInfo> { it.isDir }.then(if (descending) by.reversed() else by))
    }

    /** Where we are, one tappable segment per folder: a tap goes back up to it. */
    private fun breadcrumb(): View {
        val parts = if (path.isEmpty()) emptyList() else path.split('/')
        val row = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        fun seg(label: String, depth: Int) {
            val last = depth == parts.size
            row.addView(ctx.text(label, 14f, if (last) R.color.text else R.color.accent, weight = if (last) 600 else 400).apply {
                setPadding(ctx.dp(6), ctx.dp(8), ctx.dp(6), ctx.dp(8)); setSingleLine()
                if (!last) { background = ctx.pressable(0, 8); setOnClickListener { path = parts.take(depth).joinToString("/"); load() } }
            })
            if (!last) row.addView(ctx.muted("›", 14f))
        }
        seg(space ?: "", 0)
        parts.forEachIndexed { i, p -> seg(p, i + 1) }
        return android.widget.HorizontalScrollView(ctx).apply {
            isHorizontalScrollBarEnabled = false
            addView(row)
            post { fullScroll(View.FOCUS_RIGHT) }
        }
    }

    /** What is listed and how it is ordered; a second tap on the same order reverses it. */
    private fun toolbar(): View = LinearLayout(ctx).apply {
        gravity = Gravity.CENTER_VERTICAL
        setPadding(ctx.dp(20), ctx.dp(2), ctx.dp(12), ctx.dp(2))
        val folders = entries.count { it.isDir }
        val files = entries.size - folders
        val counts = listOfNotNull(
            if (folders > 0) ctx.resources.getQuantityString(R.plurals.files_folders, folders, folders) else null,
            if (files > 0) ctx.resources.getQuantityString(R.plurals.files_count, files, files) else null,
        ).joinToString(" · ")
        addView(ctx.muted(counts, 13f), LinearLayout.LayoutParams(0, -2, 1f))
        val label = ctx.s(when (sort) { Sort.NAME -> R.string.files_sort_name; Sort.DATE -> R.string.files_sort_date; Sort.SIZE -> R.string.files_sort_size })
        addView(ctx.text("$label ${if (descending) "↓" else "↑"}", 13f, R.color.accent, weight = 600).apply {
            setPadding(ctx.dp(10), ctx.dp(10), ctx.dp(10), ctx.dp(10)); background = ctx.pressable(0, 10)
            setOnClickListener {
                ctx.menu(ctx.s(R.string.files_sort), listOf(
                    ctx.s(R.string.files_sort_name) to { pick(Sort.NAME) },
                    ctx.s(R.string.files_sort_date) to { pick(Sort.DATE) },
                    ctx.s(R.string.files_sort_size) to { pick(Sort.SIZE) },
                ))
            }
        })
    }

    private fun pick(by: Sort) {
        if (by == sort) descending = !descending else { sort = by; descending = by != Sort.NAME }
        entries = sorted(raw)
        draw()
    }

    private fun row(type: Int): View = LinearLayout(ctx).apply {
        layoutParams = RecyclerView.LayoutParams(-1, ctx.dp(60))
        gravity = Gravity.CENTER_VERTICAL
        setPadding(ctx.dp(16), 0, ctx.dp(4), 0)
        background = ctx.pressable(0, 0)
        addView(FrameLayout(ctx).apply { id = 1 }, LinearLayout.LayoutParams(ctx.dp(40), ctx.dp(40)))
        val texts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(14), 0, ctx.dp(8), 0) }
        texts.addView(ctx.text("", 15f, weight = 500).apply { id = 3; setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.MIDDLE })
        texts.addView(ctx.muted("", 12f).apply { id = 4; setSingleLine() })
        addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
        addView(ctx.iconButton(R.drawable.ic_more) {}.apply { id = 5 })
    }

    private fun bindRow(v: View, e: EntryInfo) {
        val kind = kindOf(e.name, e.isDir)
        v.findViewById<FrameLayout>(1).apply {
            removeAllViews()
            addView(fileBadge(ctx, e.name, kind, 40).apply { layoutParams = FrameLayout.LayoutParams(ctx.dp(40), ctx.dp(40)) })
            // A picture the node has a thumbnail of: it covers the badge once it is there.
            val photo = if (kind == Kind.IMAGE) known[child(e.name)] else null
            val s = space
            if (photo != null && s != null) addView(android.widget.ImageView(ctx).apply {
                scaleType = android.widget.ImageView.ScaleType.CENTER_CROP
                clipToOutline = true
                outlineProvider = object : android.view.ViewOutlineProvider() {
                    override fun getOutline(view: View, outline: android.graphics.Outline) = outline.setRoundRect(0, 0, view.width, view.height, ctx.dp(8).toFloat())
                }
                Thumbs.load(ctx, s, photo.stem, this, null, 120)
            }, FrameLayout.LayoutParams(ctx.dp(40), ctx.dp(40)))
        }
        v.findViewById<android.widget.TextView>(3).text = e.name
        val detail = listOfNotNull(day(e.modified.toLong()).ifEmpty { null }, if (e.isDir) null else size(e.size.toLong())).joinToString(" · ")
        v.findViewById<android.widget.TextView>(4).apply { text = detail; visibility = if (detail.isEmpty()) View.GONE else View.VISIBLE }
        v.setOnClickListener { if (e.isDir) { path = child(e.name); load() } else preview(e) }
        v.setOnLongClickListener { rowMenu(e); true }
        v.findViewById<View>(5).setOnClickListener { rowMenu(e) }
    }

    /** The file inside the app, with the other files of the folder one swipe away. */
    private fun preview(e: EntryInfo) {
        val s = space ?: return
        val files = entries.filter { !it.isDir }
        Preview(ctx, s, path, files, files.indexOf(e).coerceAtLeast(0)) { open(it) }.show()
    }

    private fun child(name: String) = if (path.isEmpty()) name else "$path/$name"

    private fun open(e: EntryInfo) {
        val s = space ?: return
        openWithSystem(ctx, s, child(e.name))
    }

    private fun rowMenu(e: EntryInfo) {
        val items = mutableListOf<Pair<String, () -> Unit>>()
        if (!e.isDir) {
            items += ctx.s(R.string.files_menu_preview) to { preview(e) }
            items += ctx.s(R.string.preview_open_with) to { open(e) }
        }
        items += ctx.s(R.string.files_menu_rename) to {
            ctx.askText(ctx.s(R.string.files_menu_rename), e.name, ctx.s(R.string.files_menu_rename)) { name -> act2({ it.rename(space!!, child(e.name), (if (path.isEmpty()) "" else "$path/") + name) }) }
        }
        items += ctx.s(R.string.files_menu_delete) to {
            ctx.confirm(ctx.s(R.string.files_delete_title, e.name), ctx.s(if (e.isDir) R.string.files_delete_folder else R.string.files_delete_file), ctx.s(R.string.files_menu_delete)) {
                act2({ it.delete(space!!, child(e.name)) })
            }
        }
        ctx.menu(e.name, items)
    }

    private fun addMenu() = ctx.menu(null, listOf(
        ctx.s(R.string.files_menu_upload) to {
            act.launch(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)) { uploaded(it.resultCode, it.data) }
        },
        ctx.s(R.string.files_menu_new_folder) to { ctx.askText(ctx.s(R.string.files_menu_new_folder), "", ctx.s(R.string.files_create)) { name -> act2({ it.makeDir(space!!, child(name)) }) } },
        ctx.s(R.string.files_menu_new_space) to { newSpace() },
        ctx.s(R.string.files_menu_refresh) to { load(true) },
    ))

    private fun newSpace() = ctx.askText(ctx.s(R.string.files_menu_new_space), "", ctx.s(R.string.files_create)) { name ->
        Node.async(ctx, { it.createSpace(name) }) { r ->
            r.onSuccess { space = name; path = ""; CurrentSpace.set(ctx, Accounts.activeId(ctx), name); load(true) }.onFailure { ctx.toast(Node.message(it)) }
        }
    }

    /** Runs a change, then lists the folder again. */
    private fun act2(work: (uniffi.amana_ffi.AmanaClient) -> Unit) =
        Node.async(ctx, work) { r -> r.onFailure { ctx.toast(Node.message(it)) }; load() }

    private fun uploaded(result: Int, data: Intent?) {
        if (result != Activity.RESULT_OK || data == null) return
        val uris = data.clipData?.let { c -> List(c.itemCount) { c.getItemAt(it).uri } } ?: listOfNotNull(data.data)
        val target = space ?: return
        val folder = path
        ctx.toast(ctx.resources.getQuantityString(R.plurals.files_uploading, uris.size, uris.size))
        Node.async(ctx, { c ->
            uris.forEach { uri -> copyUp(c, target, folder, uri) }
        }) { r ->
            r.onFailure { ctx.toast(Node.message(it)) }.onSuccess { ctx.toast(ctx.s(R.string.files_uploaded)) }
            load()
        }
    }

    private fun copyUp(c: uniffi.amana_ffi.AmanaClient, space: String, folder: String, uri: Uri) {
        val name = ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: uri.lastPathSegment ?: "file"
        val tmp = File.createTempFile("up", ".tmp", ctx.cacheDir)
        try {
            ctx.contentResolver.openInputStream(uri)!!.use { i -> tmp.outputStream().use { o -> i.copyTo(o) } }
            c.upload(space, if (folder.isEmpty()) name else "$folder/$name", tmp.path)
        } finally { tmp.delete() }
    }

}
