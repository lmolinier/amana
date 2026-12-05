package fr.sentiens.amana

import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import uniffi.amana_ffi.AmanaClient

/** The gallery: every picture of a space by month, and the albums. Reads what the node made for the web gallery. */
class PhotosScreen(act: MainActivity) : Screen(act) {
    private sealed interface Item {
        data class Month(val label: String) : Item
        data class Pic(val photo: Photo, val index: Int) : Item
        data class Alb(val album: Album) : Item
    }

    private val ctx = act
    private var spaces: List<String> = emptyList()
    private var space: String? = null
    private var photos: List<Photo> = emptyList()
    private var albums: List<Album> = emptyList()
    private var error: String? = null
    private var loaded = false
    /** Each load gets a number: one that is not the latest when it ends is out of date and dropped. */
    private var generation = 0
    /** `null`: the library; "albums": the list of albums; else the id of the open album. */
    private var view: String? = null
    private val selected = linkedSetOf<String>()

    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val grid = RecyclerView(ctx).apply {
        layoutManager = GridLayoutManager(ctx, 6).apply {
            spanSizeLookup = object : GridLayoutManager.SpanSizeLookup() {
                override fun getSpanSize(p: Int) = when (items.getOrNull(p)) { is Item.Month -> 6; is Item.Alb -> 3; else -> 2 }
            }
        }
        clipToPadding = false
        setPadding(ctx.dp(10), 0, ctx.dp(10), ctx.dp(24))
    }
    private var items: List<Item> = emptyList()
    private val rows = Rows<Item>(::cell, ::bindCell, { if (it is Item.Month) 1 else if (it is Item.Alb) 2 else 0 })
    override val root: View = column

    private val album get() = albums.find { it.id == view }
    private val byHash get() = photos.associateBy { it.hash }
    private val writable = true

    init { grid.adapter = rows }

    override fun onShow() = load()

    override fun onBack(): Boolean {
        if (selected.isNotEmpty()) { selected.clear(); draw(); return true }
        if (album != null) { view = "albums"; draw(); return true }
        return false
    }

    private fun load(force: Boolean = false) {
        if (Config.loadTicket(ctx) == null) { draw(); return }
        val wanted = space ?: PhotoSettings(ctx).space
        val mine = ++generation
        Node.async(ctx, { c ->
            val all = c.spaces().map { it.name }
            val use = wanted.takeIf { it in all } ?: all.firstOrNull()
            val pics = if (use != null) Library.photos(c, use) else emptyList()
            val albs = if (use != null) Library.albums(ctx, c, use) else emptyList()
            Triple(all to use, pics, albs)
        }) { r ->
            if (mine != generation) return@async
            r.onSuccess { (s, pics, albs) ->
                spaces = s.first; space = s.second; photos = pics; albums = albs; error = null; loaded = true
                selected.retainAll(pics.map { it.hash }.toSet())
            }.onFailure { error = Node.message(it) }
            draw()
        }
        if (force) Thumbs.forget(wanted)
        draw()
    }

    private fun draw() {
        column.removeAllViews()
        val head = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(20), ctx.dp(18), ctx.dp(20), ctx.dp(8)) }
        val title = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        if (selected.isNotEmpty()) {
            title.addView(ctx.iconButton(R.drawable.ic_close) { selected.clear(); draw() })
            title.addView(ctx.text("${selected.size} selected", 20f, display = true), LinearLayout.LayoutParams(0, -2, 1f))
            title.addView(ctx.iconButton(R.drawable.ic_album, R.color.accent) { addToAlbum() })
            if (album != null) title.addView(ctx.iconButton(R.drawable.ic_close, R.color.accent) { removeFromAlbum() })
            title.addView(ctx.iconButton(R.drawable.ic_delete, R.color.bad) { deleteSelected() })
        } else {
            if (album != null) title.addView(ctx.iconButton(R.drawable.ic_back) { onBack() })
            title.addView(ctx.heading(album?.name ?: "Photos"), LinearLayout.LayoutParams(0, -2, 1f))
            if (album != null) title.addView(ctx.iconButton(R.drawable.ic_more) { albumMenu(album!!) })
            else if (view == "albums") title.addView(ctx.iconButton(R.drawable.ic_plus, R.color.accent) { newAlbum() })
        }
        head.addView(title)
        if (selected.isEmpty() && album == null) {
            val tabs = mutableListOf("Library" to (view == null), "Albums" to (view == "albums"))
            head.addView(ctx.chips(tabs) { i -> view = if (i == 0) null else "albums"; draw() }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(10) })
            if (spaces.size > 1) head.addView(ctx.chips(spaces.map { it to (it == space) }) { i -> space = spaces[i]; view = null; load(true) },
                LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(8) })
        }
        val shown = if (album != null) list().size else photos.size
        if (loaded && selected.isEmpty()) head.addView(ctx.muted(if (view == "albums") "${albums.size} album(s)" else "$shown photo(s)", 13f).apply { setPadding(0, ctx.dp(8), 0, 0) })
        column.addView(head)

        when {
            Config.loadTicket(ctx) == null -> column.addView(ctx.empty(R.drawable.ic_image, "No node yet", "Paste your node's ticket in Settings to see your photos.",
                ctx.pill("Open Settings", true) { act.show(MainActivity.SETTINGS) }))
            error != null -> column.addView(ctx.empty(R.drawable.ic_info, "Cannot reach the node", error!!, ctx.pill("Try again", true) { load(true) }))
            !loaded -> column.addView(ctx.muted("Loading…").apply { setPadding(ctx.dp(20), ctx.dp(20), 0, 0) })
            space == null -> column.addView(ctx.empty(R.drawable.ic_image, "No space yet", "Create a space in Files, or turn on photo backup in Settings."))
            view == "albums" && albums.isEmpty() -> column.addView(ctx.empty(R.drawable.ic_album, "No album yet", "Albums group pictures without moving them.",
                ctx.pill("New album", true) { newAlbum() }))
            view == null && photos.isEmpty() -> column.addView(ctx.empty(R.drawable.ic_image, "No pictures yet", "Turn on photo backup in Settings, or add pictures to this space.",
                ctx.pill("Photo backup", true) { act.show(MainActivity.SETTINGS) }))
            else -> { buildItems(); column.addView(grid, LinearLayout.LayoutParams(-1, 0, 1f)) }
        }
    }

    /** What the grid shows: the library or the open album. */
    private fun list(): List<Photo> =
        album?.let { a -> val by = byHash; a.items.mapNotNull { by[it] } } ?: photos

    private fun buildItems() {
        items = if (view == "albums") albums.map { Item.Alb(it) } else {
            val shown = list()
            val out = mutableListOf<Item>()
            var month = -1
            shown.forEachIndexed { i, p ->
                if (album == null && p.month != month) { month = p.month; out += Item.Month(monthLabel(month)) }
                out += Item.Pic(p, i)
            }
            out
        }
        rows.items = items
    }

    private fun cell(type: Int): View = when (type) {
        1 -> ctx.text("", 16f, display = true).apply {
            layoutParams = RecyclerView.LayoutParams(-1, -2); setPadding(ctx.dp(8), ctx.dp(16), 0, ctx.dp(6))
        }
        2 -> LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = RecyclerView.LayoutParams(-1, -2)
            setPadding(ctx.dp(5), ctx.dp(5), ctx.dp(5), ctx.dp(8))
            addView(FrameLayout(ctx).apply {
                background = ctx.shape(ctx.col(R.color.panel2), 14)
                clipToOutline = true; outlineProvider = android.view.ViewOutlineProvider.BACKGROUND
                addView(ImageView(ctx).apply { id = 1; scaleType = ImageView.ScaleType.CENTER_CROP }, FrameLayout.LayoutParams(-1, -1))
            }, LinearLayout.LayoutParams(-1, ctx.dp(130)))
            addView(ctx.text("", 14f, weight = 600).apply { id = 2; setSingleLine(); setPadding(ctx.dp(4), ctx.dp(6), 0, 0) })
            addView(ctx.muted("").apply { id = 3; setPadding(ctx.dp(4), 0, 0, 0) })
        }
        else -> FrameLayout(ctx).apply {
            layoutParams = RecyclerView.LayoutParams(-1, ctx.dp(1))
            addView(ImageView(ctx).apply { id = 1; scaleType = ImageView.ScaleType.CENTER_CROP }, FrameLayout.LayoutParams(-1, -1).apply { setMargins(ctx.dp(2), ctx.dp(2), ctx.dp(2), ctx.dp(2)) })
            addView(ImageView(ctx).apply { id = 2; setImageResource(R.drawable.ic_check); setColorFilter(ctx.col(R.color.accent_on)); setPadding(ctx.dp(3), ctx.dp(3), ctx.dp(3), ctx.dp(3)) },
                FrameLayout.LayoutParams(ctx.dp(24), ctx.dp(24), Gravity.TOP or Gravity.END).apply { setMargins(0, ctx.dp(8), ctx.dp(8), 0) })
            addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
                if (v.layoutParams.height != v.width && v.width > 0) { v.layoutParams.height = v.width; v.requestLayout() }
            }
        }
    }

    private fun bindCell(v: View, item: Item) {
        val s = space ?: return
        when (item) {
            is Item.Month -> (v as android.widget.TextView).text = item.label
            is Item.Alb -> {
                val a = item.album
                val by = byHash
                val cover = by[a.cover] ?: a.items.firstNotNullOfOrNull { by[it] }
                val img = v.findViewById<ImageView>(1)
                img.scaleType = ImageView.ScaleType.CENTER_CROP
                img.clearColorFilter()
                if (cover != null) Thumbs.load(ctx, s, cover.stem, img, ctx.getDrawable(R.drawable.ic_image)?.also { it.setTint(ctx.col(R.color.muted)) })
                else { img.tag = null; img.setImageResource(R.drawable.ic_album); img.scaleType = ImageView.ScaleType.CENTER; img.setColorFilter(ctx.col(R.color.muted)) }
                v.findViewById<android.widget.TextView>(2).text = a.name
                v.findViewById<android.widget.TextView>(3).text = "${a.items.count { it in by }} photo(s)"
                v.setOnClickListener { view = a.id; draw() }
            }
            is Item.Pic -> {
                val p = item.photo
                Thumbs.load(ctx, s, p.stem, v.findViewById(1), ctx.getDrawable(R.drawable.ic_image)?.also { it.setTint(ctx.col(R.color.line)) })
                val on = p.hash in selected
                v.findViewById<ImageView>(2).apply {
                    visibility = if (selected.isNotEmpty()) View.VISIBLE else View.GONE
                    background = ctx.shape(if (on) ctx.col(R.color.accent) else 0x66000000, 12, if (on) 0 else 0xFFFFFFFF.toInt())
                    setColorFilter(if (on) ctx.col(R.color.accent_on) else 0)
                }
                v.alpha = if (on) 0.7f else 1f
                v.setOnClickListener { if (selected.isNotEmpty()) toggle(p) else Viewer(ctx, s, list(), item.index).show() }
                v.setOnLongClickListener { toggle(p); true }
            }
        }
    }

    private fun toggle(p: Photo) {
        if (!selected.add(p.hash)) selected.remove(p.hash)
        draw()
    }

    // ---- Albums ---------------------------------------------------------------------------

    private fun change(work: (AmanaClient) -> Unit) =
        Node.async(ctx, work) { r -> r.onFailure { ctx.toast(Node.message(it)) }; load() }

    private fun newAlbum(with: List<String> = emptyList()) {
        val s = space ?: return
        ctx.askText("New album", "", "Create") { name ->
            Node.async(ctx, { c -> Library.create(ctx, c, s, name, with) }) { r ->
                r.onFailure { ctx.toast(Node.message(it)) }
                r.onSuccess { selected.clear(); view = if (with.isEmpty()) "albums" else view }
                load()
            }
        }
    }

    private fun addToAlbum() {
        val s = space ?: return
        val hashes = selected.toList()
        val options = albums.map { a ->
            a.name to {
                selected.clear()
                change { c ->
                    Library.update(ctx, c, s, a.id) { fresh ->
                        val merged = fresh.items + hashes.filter { it !in fresh.items }
                        fresh.copy(items = merged, cover = fresh.cover ?: merged.firstOrNull())
                    }
                }
            }
        } + ("New album…" to { newAlbum(hashes) })
        ctx.menu("Add to album", options)
    }

    private fun removeFromAlbum() {
        val s = space ?: return
        val a = album ?: return
        val gone = selected.toSet()
        selected.clear()
        change { c ->
            Library.update(ctx, c, s, a.id) { fresh ->
                val rest = fresh.items.filter { it !in gone }
                fresh.copy(items = rest, cover = if (fresh.cover in gone) rest.firstOrNull() else fresh.cover)
            }
        }
    }

    private fun albumMenu(a: Album) {
        val s = space ?: return
        ctx.menu(a.name, listOf(
            "Rename" to { ctx.askText("Rename album", a.name, "Rename") { n -> change { c -> Library.update(ctx, c, s, a.id) { it.copy(name = n) } } } },
            "Delete album" to {
                ctx.confirm("Delete \"${a.name}\"?", "The pictures stay in the space.", "Delete") {
                    view = "albums"; change { c -> Library.delete(c, s, a) }
                }
            },
        ))
    }

    private fun deleteSelected() {
        val s = space ?: return
        val victims = photos.filter { it.hash in selected }
        ctx.confirm("Delete ${victims.size} picture(s)?", "The files are deleted from the space.", "Delete") {
            selected.clear()
            change { c -> victims.forEach { c.delete(s, it.path) } }
        }
    }
}
