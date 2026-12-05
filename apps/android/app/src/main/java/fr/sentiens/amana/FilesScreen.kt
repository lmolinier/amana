package fr.sentiens.amana

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.view.Gravity
import android.view.View
import android.webkit.MimeTypeMap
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
    private var entries: List<EntryInfo> = emptyList()
    private var error: String? = null
    private var loading = false
    private var generation = 0

    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val list = RecyclerView(ctx).apply { layoutManager = LinearLayoutManager(ctx); clipToPadding = false; setPadding(ctx.dp(16), 0, ctx.dp(16), ctx.dp(24)) }
    private val rows = Rows<EntryInfo>(::row, ::bindRow)
    override val root: View = column

    init { list.adapter = rows }

    override fun onShow() = load()

    override fun onBack(): Boolean {
        if (path.isEmpty()) return false
        path = path.substringBeforeLast('/', "")
        load()
        return true
    }

    private fun load(refreshSpaces: Boolean = false) {
        if (Config.loadTicket(ctx) == null) { draw(); return }
        loading = true
        val wanted = space
        val where = path
        val mine = ++generation
        Node.async(ctx, { c ->
            val all = if (refreshSpaces || spaces.isEmpty()) c.spaces().map { it.name } else spaces
            val use = wanted?.takeIf { it in all } ?: all.firstOrNull()
            Triple(all, use, if (use != null) c.list(use, where) else emptyList())
        }) { r ->
            if (mine != generation) return@async // a newer listing was asked for meanwhile
            loading = false
            r.onSuccess { (all, use, list) ->
                spaces = all; if (use != space) path = ""; space = use; error = null
                entries = list.filter { !(path.isEmpty() && isReserved(it.name)) }
                    .sortedWith(compareByDescending<EntryInfo> { it.isDir }.thenBy { it.name.lowercase() })
            }.onFailure { error = Node.message(it); entries = emptyList() }
            draw()
        }
        draw()
    }

    private fun draw() {
        column.removeAllViews()
        val head = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(20), ctx.dp(18), ctx.dp(20), ctx.dp(8)) }
        val title = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        title.addView(ctx.heading("Files"), LinearLayout.LayoutParams(0, -2, 1f))
        if (space != null) title.addView(ctx.iconButton(R.drawable.ic_plus, R.color.accent) { addMenu() })
        head.addView(title)
        if (spaces.size > 1) {
            head.addView(ctx.chips(spaces.map { it to (it == space) }) { i -> space = spaces[i]; path = ""; load() },
                LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(10) })
        }
        if (path.isNotEmpty()) {
            val crumb = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL; setPadding(0, ctx.dp(8), 0, 0) }
            crumb.addView(ctx.iconButton(R.drawable.ic_back) { onBack() }, LinearLayout.LayoutParams(ctx.dp(36), ctx.dp(36)))
            crumb.addView(ctx.muted("$space / $path", 14f).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.START })
            head.addView(crumb)
        }
        column.addView(head)

        when {
            Config.loadTicket(ctx) == null -> column.addView(ctx.empty(R.drawable.ic_folder, "No node yet", "Paste your node's ticket in Settings to see your files.",
                ctx.pill("Open Settings", true) { act.show(MainActivity.SETTINGS) }))
            error != null -> column.addView(ctx.empty(R.drawable.ic_info, "Cannot reach the node", error!!,
                ctx.pill("Try again", true) { load(true) }))
            space == null -> column.addView(if (loading) ctx.muted("Loading…").apply { setPadding(ctx.dp(20), ctx.dp(20), 0, 0) }
                else ctx.empty(R.drawable.ic_folder, "No space yet", "Create a space to start storing files.",
                    ctx.pill("Create a space", true) { newSpace() }))
            entries.isEmpty() && !loading -> column.addView(ctx.empty(R.drawable.ic_folder, "Nothing here", "Add a file or make a folder with the + button."))
            else -> {
                rows.items = entries
                column.addView(list, LinearLayout.LayoutParams(-1, 0, 1f))
            }
        }
    }

    private fun row(type: Int): View = LinearLayout(ctx).apply {
        layoutParams = androidx.recyclerview.widget.RecyclerView.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8) }
        gravity = Gravity.CENTER_VERTICAL
        setPadding(ctx.dp(12), ctx.dp(10), ctx.dp(4), ctx.dp(10))
        background = ctx.pressable(ctx.col(R.color.panel), 14, ctx.col(R.color.line))
        val badge = FrameLayout(ctx).apply {
            id = 1
            addView(android.widget.ImageView(ctx).apply { id = 2 }, FrameLayout.LayoutParams(ctx.dp(22), ctx.dp(22), Gravity.CENTER))
        }
        addView(badge, LinearLayout.LayoutParams(ctx.dp(42), ctx.dp(42)))
        val texts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(12), 0, ctx.dp(8), 0) }
        texts.addView(ctx.text("", 15f, weight = 600).apply { id = 3; setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.MIDDLE })
        texts.addView(ctx.muted("").apply { id = 4 })
        addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
        addView(ctx.iconButton(R.drawable.ic_more) {}.apply { id = 5 })
    }

    private fun bindRow(v: View, e: EntryInfo) {
        val badge = v.findViewById<FrameLayout>(1)
        badge.background = ctx.shape(ctx.col(if (e.isDir) R.color.saffron_soft else R.color.accent_soft), 12)
        v.findViewById<android.widget.ImageView>(2).apply {
            setImageResource(if (e.isDir) R.drawable.ic_folder else if (isPicture(e.name)) R.drawable.ic_image else R.drawable.ic_file)
            setColorFilter(ctx.col(R.color.accent))
        }
        v.findViewById<android.widget.TextView>(3).text = e.name
        v.findViewById<android.widget.TextView>(4).text =
            listOfNotNull(if (e.isDir) null else size(e.size.toLong()), day(e.modified.toLong()).ifEmpty { null }).joinToString(" · ")
        v.setOnClickListener { if (e.isDir) { path = child(e.name); load() } else open(e) }
        v.findViewById<View>(5).setOnClickListener { rowMenu(e) }
    }

    private fun child(name: String) = if (path.isEmpty()) name else "$path/$name"

    private fun open(e: EntryInfo) {
        val id = "$space/${child(e.name)}"
        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(e.name.substringAfterLast('.', "").lowercase()) ?: "*/*"
        val uri = DocumentsContract.buildDocumentUri(AmanaDocumentsProvider.AUTHORITY, id)
        ctx.toast("Opening ${e.name}…")
        runCatching {
            ctx.startActivity(Intent.createChooser(
                Intent(Intent.ACTION_VIEW).setDataAndType(uri, mime).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION), null))
        }.onFailure { ctx.toast("No app can open this file.") }
    }

    private fun rowMenu(e: EntryInfo) {
        val items = mutableListOf<Pair<String, () -> Unit>>()
        if (!e.isDir) items += "Open" to { open(e) }
        items += "Rename" to {
            ctx.askText("Rename", e.name, "Rename") { name -> act2({ it.rename(space!!, child(e.name), (if (path.isEmpty()) "" else "$path/") + name) }) }
        }
        items += "Delete" to {
            ctx.confirm("Delete ${e.name}?", if (e.isDir) "The folder and everything in it will be deleted." else "The file will be deleted.", "Delete") {
                act2({ it.delete(space!!, child(e.name)) })
            }
        }
        ctx.menu(e.name, items)
    }

    private fun addMenu() = ctx.menu(null, listOf(
        "Upload a file" to {
            act.startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true), UPLOAD)
        },
        "New folder" to { ctx.askText("New folder", "", "Create") { name -> act2({ it.makeDir(space!!, child(name)) }) } },
        "New space" to { newSpace() },
        "Refresh" to { load(true) },
    ))

    private fun newSpace() = ctx.askText("New space", "", "Create") { name ->
        Node.async(ctx, { it.createSpace(name) }) { r ->
            r.onSuccess { space = name; path = ""; load(true) }.onFailure { ctx.toast(Node.message(it)) }
        }
    }

    /** Runs a change, then lists the folder again. */
    private fun act2(work: (uniffi.amana_ffi.AmanaClient) -> Unit) =
        Node.async(ctx, work) { r -> r.onFailure { ctx.toast(Node.message(it)) }; load() }

    override fun onResult(code: Int, result: Int, data: Intent?) {
        if (code != UPLOAD || result != Activity.RESULT_OK || data == null) return
        val uris = data.clipData?.let { c -> List(c.itemCount) { c.getItemAt(it).uri } } ?: listOfNotNull(data.data)
        val target = space ?: return
        val folder = path
        ctx.toast("Uploading ${uris.size} file(s)…")
        Node.async(ctx, { c ->
            uris.forEach { uri -> copyUp(c, target, folder, uri) }
        }) { r ->
            r.onFailure { ctx.toast(Node.message(it)) }.onSuccess { ctx.toast("Uploaded.") }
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

    private companion object { const val UPLOAD = 11 }
}
