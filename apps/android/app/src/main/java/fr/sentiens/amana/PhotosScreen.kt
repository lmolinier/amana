package fr.sentiens.amana

import android.app.Dialog
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.drawable.ColorDrawable
import android.view.Gravity
import android.content.Context
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import kotlin.concurrent.thread
import uniffi.amana_ffi.AmanaClient

/**
 * The gallery: every picture of a space by month, and the albums. Reads what the node made for the
 * web gallery. It opens on what the last visit found (kept on disk) and asks the node for what changed.
 */
class PhotosScreen(act: MainActivity) : Screen(act) {
    private sealed interface Item {
        data class Month(val label: String, val count: Int, val hashes: List<String>) : Item
        data class Pic(val photo: Photo, val index: Int) : Item
        data class Alb(val album: Album) : Item
    }

    private val ctx = act
    private var space: String? = null
    /** The gallery of the space is switched off (in the account's configuration): there is nothing to show. */
    private var galleryOff = false
    private var photos: List<Photo> = emptyList()
        set(value) { field = value; byHashCache = null }
    private var byHashCache: Map<String, Photo>? = null
    private var albums: List<Album> = emptyList()
    /** Where the pictures were taken (`null`: not asked yet) and, when one place is open, its pictures. */
    private var spots: List<Spot>? = null
    private var spotsAt = 0L
    private var spotsLoading = false
    private var placeStems: Set<String> = emptySet()
    /** The persons the node's `faces` index found, shown like albums (`null`: not asked yet). */
    private var people: List<Album>? = null
    private var peopleAt = 0L
    private var peopleLoading = false
    private var error: String? = null
    private var loaded = false
    /** The node is being asked, behind what is already shown. */
    private var refreshing = false
    private var lastRefresh = 0L
    /** Each load gets a number: one that is not the latest when it ends is out of date and dropped. */
    private var generation = 0
    /** `null`: the library; "albums": the list of albums; else the id of the open album. */
    private var view: String? = null
    private val selected = linkedSetOf<String>()
    /** Choosing pictures, even before the first is chosen (the button), not only by a long press. */
    private var selecting = false
    private val inSelection get() = selecting || selected.isNotEmpty()

    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val headBox = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    /** The search field: it lives outside the head, which is made again at each change, so that it keeps what is typed and the keyboard. */
    private val searchField = ctx.field(ctx.s(R.string.photos_search_hint)).apply {
        imeOptions = android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH
        gravity = Gravity.CENTER_VERTICAL; setPadding(ctx.dp(40), 0, ctx.dp(40), 0); setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.END
        background = ctx.shape(ctx.col(R.color.panel), 24, ctx.col(R.color.line))
    }
    private val searchBox = FrameLayout(ctx).apply {
        visibility = View.GONE
        addView(searchField, FrameLayout.LayoutParams(-1, -1))
        addView(ctx.icon(R.drawable.ic_search, R.color.muted).apply { layoutParams = FrameLayout.LayoutParams(ctx.dp(20), ctx.dp(20), Gravity.CENTER_VERTICAL or Gravity.START).apply { leftMargin = ctx.dp(14) } })
    }
    /** Empties the field; once it is empty, folds the search back into the banner. */
    private val searchClear = ctx.iconButton(R.drawable.ic_close) { if (searchField.text.isEmpty()) closeSearch() else searchField.setText("") }.apply {
        layoutParams = FrameLayout.LayoutParams(ctx.dp(40), ctx.dp(40), Gravity.CENTER_VERTICAL or Gravity.END)
    }

    /** The banner, on one line: the four views as pictograms, and the search, which opens to the left over them. */
    private val tabViews = listOf<String?>(null, "albums", "places", "people")
    private val tabButtons: List<FrameLayout> = listOf(
        R.drawable.ic_image to R.string.photos_tab_library, R.drawable.ic_album to R.string.photos_tab_albums,
        R.drawable.ic_pin to R.string.photos_tab_places, R.drawable.ic_people to R.string.photos_tab_people,
    ).mapIndexed { i, (icon, name) ->
        FrameLayout(ctx).apply {
            contentDescription = ctx.s(name)
            addView(ctx.icon(icon, R.color.text, 20).apply { layoutParams = FrameLayout.LayoutParams(ctx.dp(20), ctx.dp(20), Gravity.CENTER) })
            setOnClickListener { clearSearch(); searchOpen = false; view = tabViews[i]; draw() }
        }
    }
    private val tabsBar = LinearLayout(ctx).apply {
        background = ctx.shape(ctx.col(R.color.panel), 22, ctx.col(R.color.line))
        setPadding(ctx.dp(3), ctx.dp(3), ctx.dp(3), ctx.dp(3))
        tabButtons.forEach { addView(it) }
    }
    private val loupe = FrameLayout(ctx).apply {
        contentDescription = ctx.s(R.string.photos_search_hint)
        background = ctx.shape(ctx.col(R.color.panel), 22, ctx.col(R.color.line))
        addView(ctx.icon(R.drawable.ic_search, R.color.text, 20).apply { layoutParams = FrameLayout.LayoutParams(ctx.dp(20), ctx.dp(20), Gravity.CENTER) })
        setOnClickListener { openSearch() }
    }
    private val banner = LinearLayout(ctx).apply {
        gravity = Gravity.CENTER_VERTICAL
        setPadding(ctx.dp(20), ctx.dp(8), ctx.dp(20), ctx.dp(6))
        visibility = View.GONE
        layoutTransition = android.animation.LayoutTransition().apply { enableTransitionType(android.animation.LayoutTransition.CHANGING) }
        addView(tabsBar, LinearLayout.LayoutParams(0, ctx.dp(42), 1f))
        addView(loupe, LinearLayout.LayoutParams(ctx.dp(48), ctx.dp(42)).apply { leftMargin = ctx.dp(8) })
        addView(searchBox, LinearLayout.LayoutParams(0, ctx.dp(42), 1f).apply { leftMargin = ctx.dp(8) })
    }
    /** The words last searched, the hashes of what they found, and what is waiting to be sent. */
    private var searched = ""
    private var found: Set<String> = emptySet()
    private var searchGeneration = 0
    private val handler = android.os.Handler(android.os.Looper.getMainLooper())
    private var muteSearch = false
    /** The search is open: the last choice of the banner, which shows the field. */
    private var searchOpen = false
    private val body = FrameLayout(ctx)
    private val actionBar = LinearLayout(ctx).apply {
        setPadding(ctx.dp(8), ctx.dp(4), ctx.dp(8), ctx.dp(4))
        background = ctx.shape(ctx.col(R.color.panel), 0, ctx.col(R.color.line))
    }
    /** Pictures per row: pinch to change it, from 2 to 8; kept for next time. */
    private var columns = GallerySettings.columns(ctx).coerceIn(MIN_COLUMNS, MAX_COLUMNS)
    // 840 is a multiple of every number of columns from 2 to 8: a picture takes 840 / columns.
    private val layout = GridLayoutManager(ctx, SPANS).apply {
        spanSizeLookup = object : GridLayoutManager.SpanSizeLookup() {
            override fun getSpanSize(p: Int) = when (items.getOrNull(p)) { is Item.Month -> SPANS; is Item.Alb -> SPANS / 2; else -> SPANS / columns }
        }
    }
    private val cellPx get() = ((grid.width - grid.paddingLeft - grid.paddingRight) / columns).coerceAtLeast(ctx.dp(60))
    private val grid = RecyclerView(ctx).apply {
        layoutManager = layout
        clipToPadding = false
        setPadding(ctx.dp(8), 0, ctx.dp(8), ctx.dp(24))
        setItemViewCacheSize(24)
        setHasFixedSize(true)
    }
    private val scrubber = Scrubber()
    private var items: List<Item> = emptyList()
    private var scrollingDown = true
    private val rows = Rows<Item>(::cell, ::bindCell, { if (it is Item.Month) 1 else if (it is Item.Alb) 2 else 0 })
    override val root: View = column

    private val album get() = albums.find { it.id == view } ?: people?.find { it.id == view }
    /** The open album is a person: it is the node's grouping of faces, not a file of the space. */
    private val person get() = album?.id?.startsWith(Library.PERSON) == true
    /** The pictures by hash, made once for each list of pictures: every album cell asks for it at each bind. */
    private val byHash: Map<String, Photo> get() = byHashCache ?: photos.associateBy { it.hash }.also { byHashCache = it }

    init {
        grid.adapter = rows
        // Two fingers: spread to see fewer, larger pictures, pinch to see more of them.
        val pinch = ScaleGestureDetector(ctx, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
            private var acc = 1f
            override fun onScaleBegin(d: ScaleGestureDetector): Boolean { acc = 1f; return true }
            override fun onScale(d: ScaleGestureDetector): Boolean {
                acc *= d.scaleFactor
                if (acc > 1.25f) { acc = 1f; setColumns(columns - 1) }
                else if (acc < 0.8f) { acc = 1f; setColumns(columns + 1) }
                return true
            }
        })
        // Ahead of the scroll: the thumbnails of the next screens, in the direction it goes.
        val ahead = Runnable {
            val s = space ?: return@Runnable
            if (view != null) return@Runnable
            val first = layout.findFirstVisibleItemPosition(); val last = layout.findLastVisibleItemPosition()
            if (first < 0) return@Runnable
            val span = (last - first + 1).coerceAtLeast(columns)
            val range = if (scrollingDown) (last + 1)..(last + span * 3) else (first - 1) downTo (first - span * 3)
            Thumbs.prefetch(ctx, s, range.mapNotNull { (items.getOrNull(it) as? Item.Pic)?.photo?.stem })
        }
        grid.addOnScrollListener(object : RecyclerView.OnScrollListener() {
            override fun onScrolled(r: RecyclerView, dx: Int, dy: Int) {
                if (dy == 0) return
                scrollingDown = dy > 0
                r.removeCallbacks(ahead); r.postDelayed(ahead, 120)
            }
        })
        grid.onPullDown { reload() }
        grid.addOnItemTouchListener(object : RecyclerView.SimpleOnItemTouchListener() {
            override fun onInterceptTouchEvent(r: RecyclerView, e: MotionEvent): Boolean {
                if (view == null) pinch.onTouchEvent(e)
                return pinch.isInProgress
            }
        })
        searchBox.addView(searchClear)
        searchField.addTextChangedListener(object : android.text.TextWatcher {
            override fun beforeTextChanged(t: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun onTextChanged(t: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun afterTextChanged(e: android.text.Editable?) {
                if (!muteSearch) { handler.removeCallbacks(runSearch); handler.postDelayed(runSearch, 350) }
            }
        })
        searchField.setOnEditorActionListener { v, action, _ ->
            if (action == android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH) {
                handler.removeCallbacks(runSearch); runSearch.run()
                (ctx.getSystemService(Context.INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).hideSoftInputFromWindow(v.windowToken, 0)
                true
            } else false
        }
        column.addView(headBox, LinearLayout.LayoutParams(-1, -2))
        column.addView(banner, LinearLayout.LayoutParams(-1, -2))
        column.addView(body, LinearLayout.LayoutParams(-1, 0, 1f))
        column.addView(actionBar, LinearLayout.LayoutParams(-1, -2))
    }

    /** The version of the gallery settings the pictures on screen were chosen with. */
    private var seenSettings = GallerySettings.version

    /** What is still to run when the tab is left or rebuilt (the typed search) is not run for a screen nobody sees. */
    override fun onHide() { handler.removeCallbacks(runSearch) }

    override fun onShow() {
        if (seenSettings != GallerySettings.version) {
            seenSettings = GallerySettings.version
            // A space may have been switched off, or its folders changed: start again from the node's list.
            loaded = false; photos = emptyList(); albums = emptyList(); spots = null; people = null; view = null
            load(true)
        } else load()
    }

    /** The words typed are sent to the node, which finds the pictures; nothing is sent for nothing, and an answer that is not the latest is dropped. */
    private val runSearch = Runnable {
        val q = searchField.text.toString().trim()
        val use = space
        if (q.isEmpty() || use == null) { if (view == "search") { view = null; draw() }; searched = ""; return@Runnable }
        if (q == searched && view == "search") return@Runnable
        val mine = ++searchGeneration
        Node.async(ctx, { c -> c.search(use, q) }) { r ->
            if (mine != searchGeneration) return@async
            r.onSuccess { hashes ->
                searched = q
                found = hashes.map { h -> h.filter { it.isLetterOrDigit() } }.toSet()
                view = "search"; draw()
            }.onFailure { ctx.toast(Node.message(it)) }
        }
    }

    /** The field comes out of the banner, on the library, and the keyboard with it. */
    private fun openSearch() {
        searchOpen = true
        if (view != null && view != "search") view = null
        draw()
        searchField.requestFocus()
        searchField.post { (ctx.getSystemService(Context.INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).showSoftInput(searchField, 0) }
    }

    /** The field goes back into the banner, with what was typed and found. */
    private fun closeSearch() {
        clearSearch()
        searchOpen = false
        if (view == "search") view = null
        (ctx.getSystemService(Context.INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).hideSoftInputFromWindow(searchField.windowToken, 0)
        draw()
    }

    /** Leaves the search, with what was typed. */
    private fun clearSearch() {
        searchGeneration++
        handler.removeCallbacks(runSearch)
        muteSearch = true; searchField.setText(""); muteSearch = false
        searched = ""; found = emptySet()
    }

    override fun onBack(): Boolean {
        if (inSelection) { endSelection(); return true }
        if (album != null) { view = if (person) "people" else "albums"; draw(); return true }
        if (view == "place") { view = "places"; draw(); return true }
        if (searchOpen) { closeSearch(); return true }
        return false
    }

    private fun setColumns(n: Int) {
        val to = n.coerceIn(MIN_COLUMNS, MAX_COLUMNS)
        if (to == columns) return
        columns = to
        GallerySettings.setColumns(ctx, to)
        val first = layout.findFirstVisibleItemPosition().coerceAtLeast(0)
        rows.notifyDataSetChanged()
        layout.scrollToPositionWithOffset(first, 0)
        grid.performHapticFeedback(android.view.HapticFeedbackConstants.CLOCK_TICK)
    }

    private fun endSelection() { selected.clear(); selecting = false; draw() }

    // ---- Loading --------------------------------------------------------------------------

    /**
     * What the last visit found is shown first (from disk), then the node is asked, photos first:
     * the albums, which cost a round trip each, come after. Back on the tab within half a minute,
     * nothing is asked again.
     */
    private fun load(force: Boolean = false) {
        if (Config.loadTicket(ctx) == null) { draw(); return }
        if (!force && loaded && System.currentTimeMillis() - lastRefresh < 30_000) { draw(); return }
        val account = Accounts.activeId(ctx)
        val wanted = space ?: CurrentSpace.get(ctx, account) ?: PhotoSettings(ctx).space
        val wantedOn = GallerySettings.isOn(ctx, account, wanted)
        val mine = ++generation
        if (force) Thumbs.forget(wanted)
        if (!loaded && wantedOn) thread {
            val cached = Library.cachedPhotos(ctx, account, wanted)
            val cachedAlbums = Library.cachedAlbums(ctx, account, wanted)
            if (cached != null) ctx.runOnUiThread {
                if (mine == generation && !loaded) {
                    space = wanted; photos = GallerySettings.shown(ctx, account, wanted, cached); albums = cachedAlbums ?: emptyList(); loaded = true
                    Thumbs.preloadAll(ctx, wanted, cached.map { it.stem })
                    draw()
                }
            }
        }
        refreshing = true
        val seenSeq = if (force) null else knownSeq?.takeIf { loaded && space == wanted }
        Node.async(ctx, { c ->
            val all = c.spaces().map { it.name }
            val use = wanted.takeIf { it in all } ?: all.firstOrNull()
            if (use != null && !GallerySettings.isOn(ctx, account, use)) return@async Fetched(use, null, emptyList(), off = true)
            // The list is read again only if the space has a newer version than the one it was read
            // at: asking costs one small answer, the list tens of thousands of rows (and a rewrite
            // of the copy kept on the phone).
            val seq = use?.let { c.latestSeq(it) }
            if (seenSeq != null && seq == seenSeq) return@async Fetched(use, seq, null)
            val pics = if (use != null) Library.photos(c, use) else emptyList()
            if (use != null) { Library.storePhotos(ctx, account, use, pics) }
            Fetched(use, seq, pics)
        }) { r ->
            if (mine != generation) return@async
            refreshing = false
            r.onSuccess { (use, seq, fetched, off) ->
                if (use != null) CurrentSpace.set(ctx, account, use)
                galleryOff = off; space = use; error = null; loaded = true; lastRefresh = System.currentTimeMillis()
                if (fetched != null) {
                    val shown = if (use != null) GallerySettings.shown(ctx, account, use, fetched) else fetched
                    photos = shown; knownSeq = seq
                    selected.retainAll(shown.map { it.hash }.toSet())
                    if (use != null) { Thumbs.prefetch(ctx, use, shown.take(96).map { it.stem }); Thumbs.preloadAll(ctx, use, shown.map { it.stem }) }
                }
                if (off) albums = emptyList() else loadAlbums(mine, account, use)
            }.onFailure { if (!loaded) error = Node.message(it) else ctx.toast(Node.message(it)) }
            draw()
        }
        draw()
    }

    /** What one visit to the node found: `pictures` is null when the space has not changed since it was last read. */
    private data class Fetched(val space: String?, val seq: ULong?, val pictures: List<Photo>?, val off: Boolean = false)

    /** The number of the version of the space the pictures on screen were read at. */
    private var knownSeq: ULong? = null

    private fun loadAlbums(mine: Int, account: String, use: String?) {
        if (use == null) { albums = emptyList(); return }
        Node.async(ctx, { c -> Library.albums(ctx, c, use).also { Library.storeAlbums(ctx, account, use, it) } }) { r ->
            if (mine != generation) return@async
            r.onSuccess { albums = it; draw() }
        }
    }

    // ---- The screen -----------------------------------------------------------------------

    private fun draw() {
        drawHead()
        drawBody()
        drawActions()
    }

    /** What the banner shows: the views, one lit; and the search, folded in a pictogram or opened to the left over them. */
    private fun showBanner(canSearch: Boolean, shown: Boolean) {
        banner.visibility = if (shown) View.VISIBLE else View.GONE
        val open = canSearch && searchOpen
        tabsBar.layoutParams = LinearLayout.LayoutParams(if (open) -2 else 0, ctx.dp(42), if (open) 0f else 1f)
        tabButtons.forEachIndexed { i, b ->
            b.layoutParams = LinearLayout.LayoutParams(if (open) ctx.dp(38) else 0, ctx.dp(36), if (open) 0f else 1f)
            val on = !open && view == tabViews[i]
            b.background = if (on) ctx.shape(ctx.col(R.color.accent), 18) else ctx.pressable(0, 18)
            ((b.getChildAt(0)) as ImageView).setColorFilter(ctx.col(if (on) R.color.accent_on else R.color.text))
        }
        loupe.visibility = if (canSearch && !open) View.VISIBLE else View.GONE
        searchBox.visibility = if (open) View.VISIBLE else View.GONE
    }

    private fun drawHead() {
        headBox.removeAllViews()
        val head = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(20), ctx.dp(18), ctx.dp(20), ctx.dp(8)) }
        val title = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        val shownList = list()
        if (inSelection) {
            title.addView(ctx.iconButton(R.drawable.ic_close) { endSelection() })
            title.addView(ctx.text(
                if (selected.isEmpty()) ctx.s(R.string.photos_select_hint) else ctx.resources.getQuantityString(R.plurals.photos_selected, selected.size, selected.size),
                20f, display = true), LinearLayout.LayoutParams(0, -2, 1f))
            val all = shownList.isNotEmpty() && shownList.all { it.hash in selected }
            title.addView(ctx.pill(ctx.s(if (all) R.string.photos_select_none else R.string.photos_select_all)) {
                if (all) selected.clear() else selected.addAll(shownList.map { it.hash })
                draw()
            })
        } else {
            if (album != null || view == "place") title.addView(ctx.iconButton(R.drawable.ic_back) { onBack() })
            title.addView(ctx.heading(album?.name ?: if (view == "place") ctx.s(R.string.photos_place) else ctx.s(R.string.tab_photos)), LinearLayout.LayoutParams(0, -2, 1f))
            if (album != null) title.addView(ctx.iconButton(R.drawable.ic_more) { if (person) personMenu(album!!) else albumMenu(album!!) })
            else if (view == "albums") title.addView(ctx.iconButton(R.drawable.ic_plus, R.color.accent) { newAlbum() })
        }
        head.addView(title)
        val bannerShown = !inSelection && album == null && view != "place"
        showBanner(bannerShown && loaded && photos.isNotEmpty(), bannerShown)
        if (bannerShown) {
            if (loaded) {
                val count = if (view == "albums") ctx.resources.getQuantityString(R.plurals.photos_album_count, albums.size, albums.size)
                    else if (view == "people") ctx.resources.getQuantityString(R.plurals.photos_people_count, people?.size ?: 0, people?.size ?: 0)
                    else if (view == "places") ctx.resources.getQuantityString(R.plurals.photos_count, spots?.size ?: 0, spots?.size ?: 0)
                    else ctx.resources.getQuantityString(R.plurals.photos_count, shownList.size, shownList.size)
                // On the title's line, on its right: the tabs below take the whole width.
                title.addView(ctx.muted(if (refreshing) "$count · ${ctx.s(R.string.photos_updating)}" else count, 13f), 1, LinearLayout.LayoutParams(-2, -2).apply { rightMargin = ctx.dp(4) })
            }
        } else if (loaded && !inSelection) {
            head.addView(ctx.muted(ctx.resources.getQuantityString(R.plurals.photos_count, shownList.size, shownList.size), 13f).apply { setPadding(0, ctx.dp(8), 0, 0) })
        }
        headBox.addView(head)
    }

    private fun message(v: View) { body.removeAllViews(); body.addView(v, FrameLayout.LayoutParams(-1, -2)) }

    private fun drawBody() {
        when {
            Config.loadTicket(ctx) == null -> message(ctx.empty(R.drawable.ic_image, ctx.s(R.string.photos_no_account_title), ctx.s(R.string.photos_no_account_hint),
                ctx.pill(ctx.s(R.string.login_button), true) { act.showLogin(false) }))
            error != null -> message(ctx.empty(R.drawable.ic_info, ctx.s(R.string.photos_unreachable_title), error!!, ctx.pill(ctx.s(R.string.photos_try_again), true) { error = null; load(true) }))
            !loaded -> { body.removeAllViews(); body.addView(ctx.loadingView(), FrameLayout.LayoutParams(-1, -1)) }
            galleryOff -> message(ctx.empty(R.drawable.ic_image, ctx.s(R.string.photos_gallery_off_title), ctx.s(R.string.photos_gallery_off_hint, space ?: "")))
            space == null -> message(ctx.empty(R.drawable.ic_image, ctx.s(R.string.photos_no_space_title), ctx.s(R.string.photos_no_space_hint)))
            view == "albums" && albums.isEmpty() -> message(ctx.empty(R.drawable.ic_album, ctx.s(R.string.photos_no_album_title), ctx.s(R.string.photos_no_album_hint),
                ctx.pill(ctx.s(R.string.photos_new_album), true) { newAlbum() }))
            view == "places" -> drawPlaces()
            (view == "people" || view?.startsWith(Library.PERSON) == true) && drawPeopleState() -> Unit
            view == "search" && list().isEmpty() -> message(ctx.empty(R.drawable.ic_search, ctx.s(R.string.photos_search_none_title), ctx.s(R.string.photos_search_none_hint)))
            view == null && photos.isEmpty() -> message(ctx.empty(R.drawable.ic_image, ctx.s(R.string.photos_no_pictures_title), ctx.s(R.string.photos_no_pictures_hint),
                ctx.pill(ctx.s(R.string.photos_photo_backup), true) { act.show(MainActivity.BACKUP) }))
            else -> {
                // The grid stays where it is (and so does its scroll position) while the selection or the data change.
                if (grid.parent !== body) {
                    body.removeAllViews()
                    body.addView(grid, FrameLayout.LayoutParams(-1, -1))
                    body.addView(scrubber, FrameLayout.LayoutParams(-1, -1))
                }
                buildItems()
                scrubber.visibility = if (view == null && photos.size > 60) View.VISIBLE else View.GONE
            }
        }
    }

    /**
     * The persons, asked of the node when they were not, or a while ago. Returns true when what is
     * shown is a message (still loading, none, or an error); false when the persons are there and the
     * grid shows them.
     */
    private fun drawPeopleState(): Boolean {
        val known = people
        if (known == null || System.currentTimeMillis() - peopleAt > 60_000) {
            if (!peopleLoading) {
                peopleLoading = true
                val use = space!!
                val all = photos
                val name = { n: Int -> ctx.getString(R.string.photos_person, n) }
                Node.async(ctx, { c -> Library.people(c, use, all, PeopleSettings.limit(ctx), name) }) { r ->
                    peopleLoading = false
                    if (use != space) return@async
                    r.onSuccess { people = it; peopleAt = System.currentTimeMillis() }
                        .onFailure { ctx.toast(Node.message(it)); if (people == null) people = emptyList() }
                    draw()
                }
            }
            if (known == null) { body.removeAllViews(); body.addView(ctx.loadingView(), FrameLayout.LayoutParams(-1, -1)); return true }
        }
        if (known.isEmpty()) {
            message(ctx.empty(R.drawable.ic_image, ctx.s(R.string.photos_no_people_title), ctx.s(R.string.photos_no_people_hint)))
            return true
        }
        return false
    }

    /** The map of the places; the node's `places` index is asked for when it was not, or a while ago. */
    private fun drawPlaces() {
        val known = spots
        if (known == null || System.currentTimeMillis() - spotsAt > 60_000) {
            if (!spotsLoading) {
                spotsLoading = true
                val use = space!!
                Node.async(ctx, { c -> Library.places(c, use) }) { r ->
                    spotsLoading = false
                    if (use != space) return@async
                    r.onSuccess { spots = it; spotsAt = System.currentTimeMillis() }
                        .onFailure { ctx.toast(Node.message(it)); if (spots == null) spots = emptyList() }
                    draw()
                }
            }
            if (known == null) { body.removeAllViews(); body.addView(ctx.loadingView(), FrameLayout.LayoutParams(-1, -1)); return }
        }
        if (known.isEmpty()) {
            message(ctx.empty(R.drawable.ic_image, ctx.s(R.string.photos_no_places_title), ctx.s(R.string.photos_no_places_hint)))
            return
        }
        val current = body.getChildAt(0)
        if (current is PlacesMap && body.tag === known) return
        body.removeAllViews()
        body.tag = known
        body.addView(PlacesMap(ctx, space!!, known) { here -> placeStems = here.map { it.stem }.toSet(); view = "place"; draw() }, FrameLayout.LayoutParams(-1, -1))
    }

    /** Pictures to act on: what is chosen, from the bottom bar. */
    private fun drawActions() {
        actionBar.removeAllViews()
        actionBar.visibility = if (inSelection && grid.parent === body) View.VISIBLE else View.GONE
        if (actionBar.visibility == View.GONE) return
        val any = selected.isNotEmpty()
        actionBar.addView(action(R.drawable.ic_album, ctx.s(R.string.photos_action_album), R.color.accent, any) { addToAlbum() })
        if (person) {
            actionBar.addView(action(R.drawable.ic_people, ctx.s(R.string.person_move), R.color.text, any) { moveSelectedFaces() })
            actionBar.addView(action(R.drawable.ic_close, ctx.s(R.string.person_remove), R.color.text, any) { removeSelectedFaces() })
        } else if (album != null) actionBar.addView(action(R.drawable.ic_close, ctx.s(R.string.photos_action_remove), R.color.text, any) { removeFromAlbum() })
        actionBar.addView(action(R.drawable.ic_delete, ctx.s(R.string.photos_action_delete), R.color.bad, any) { deleteSelected() })
    }

    private fun action(icon: Int, label: String, tint: Int, enabled: Boolean, onClick: () -> Unit) = LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER
        setPadding(ctx.dp(4), ctx.dp(8), ctx.dp(4), ctx.dp(8))
        alpha = if (enabled) 1f else 0.4f
        addView(ctx.icon(icon, tint).apply { layoutParams = LinearLayout.LayoutParams(ctx.dp(22), ctx.dp(22)) })
        addView(ctx.text(label, 12f, tint).apply { gravity = Gravity.CENTER; setPadding(0, ctx.dp(4), 0, 0) })
        if (enabled) { background = ctx.pressable(0, 12); isClickable = true; setOnClickListener { onClick() } }
        layoutParams = LinearLayout.LayoutParams(0, -2, 1f)
    }

    /** What the grid shows: the library or the open album. */
    private fun list(): List<Photo> =
        album?.let { a -> val by = byHash; a.items.mapNotNull { by[it] } }
            ?: when (view) {
                "place" -> photos.filter { it.stem in placeStems }
                "search" -> photos.filter { it.stem in found }
                // A person that is not there (any more, or not yet): nothing, not the whole library.
                else -> if (view?.startsWith(Library.PERSON) == true) emptyList() else photos
            }

    private fun buildItems() {
        items = if (view == "albums") albums.map { Item.Alb(it) } else if (view == "people") people.orEmpty().map { Item.Alb(it) } else {
            val shown = list()
            val out = mutableListOf<Item>()
            if (album != null) shown.forEachIndexed { i, p -> out += Item.Pic(p, i) }
            else {
                var i = 0
                while (i < shown.size) {
                    val month = shown[i].month
                    var end = i
                    while (end < shown.size && shown[end].month == month) end++
                    out += Item.Month(monthLabel(month), end - i, shown.subList(i, end).map { it.hash })
                    for (j in i until end) out += Item.Pic(shown[j], j)
                    i = end
                }
            }
            out
        }
        rows.items = items
    }

    private fun cell(type: Int): View = when (type) {
        1 -> LinearLayout(ctx).apply {
            layoutParams = RecyclerView.LayoutParams(-1, -2)
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ctx.dp(8), ctx.dp(14), ctx.dp(4), ctx.dp(4))
            addView(ctx.text("", 16f, display = true).apply { id = 1 })
            addView(ctx.muted("", 13f).apply { id = 3; setPadding(ctx.dp(8), 0, 0, 0) }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(ctx.text("", 13f, R.color.accent).apply { id = 2; setPadding(ctx.dp(10), ctx.dp(8), ctx.dp(10), ctx.dp(8)); background = ctx.pressable(0, 14) })
        }
        2 -> LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = RecyclerView.LayoutParams(-1, -2)
            setPadding(ctx.dp(5), ctx.dp(5), ctx.dp(5), ctx.dp(8))
            addView(FrameLayout(ctx).apply {
                background = ctx.shape(ctx.col(R.color.panel2), 14)
                clipToOutline = true; outlineProvider = android.view.ViewOutlineProvider.BACKGROUND
                addView(FaceImageView(ctx).apply { id = 1 }, FrameLayout.LayoutParams(-1, -1))
            }, LinearLayout.LayoutParams(-1, ctx.dp(130)))
            addView(ctx.text("", 14f, weight = 600).apply { id = 2; setSingleLine(); setPadding(ctx.dp(4), ctx.dp(6), 0, 0) })
            addView(ctx.muted("").apply { id = 3; setPadding(ctx.dp(4), 0, 0, 0) })
        }
        else -> FrameLayout(ctx).apply {
            layoutParams = RecyclerView.LayoutParams(-1, ctx.dp(1))
            addView(FaceImageView(ctx).apply { id = 1 }, FrameLayout.LayoutParams(-1, -1).apply { setMargins(ctx.dp(1), ctx.dp(1), ctx.dp(1), ctx.dp(1)) })
            addView(ImageView(ctx).apply { id = 2; setImageResource(R.drawable.ic_check); setColorFilter(ctx.col(R.color.accent_on)); setPadding(ctx.dp(3), ctx.dp(3), ctx.dp(3), ctx.dp(3)) },
                FrameLayout.LayoutParams(ctx.dp(24), ctx.dp(24), Gravity.TOP or Gravity.END).apply { setMargins(0, ctx.dp(6), ctx.dp(6), 0) })
            // Over the picture of a video: it is not a photo.
            addView(ImageView(ctx).apply {
                id = 4; setImageResource(R.drawable.ic_play); setColorFilter(0xFFFFFFFF.toInt())
                background = ctx.shape(0x88000000.toInt(), 14, 0); setPadding(ctx.dp(4), ctx.dp(4), ctx.dp(4), ctx.dp(4)); visibility = View.GONE
            }, FrameLayout.LayoutParams(ctx.dp(28), ctx.dp(28), Gravity.BOTTOM or Gravity.START).apply { setMargins(ctx.dp(6), 0, 0, ctx.dp(6)) })
            addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
                if (v.layoutParams.height != v.width && v.width > 0) { v.layoutParams.height = v.width; v.requestLayout() }
            }
        }
    }

    private fun bindCell(v: View, item: Item) {
        val s = space ?: return
        when (item) {
            is Item.Month -> {
                v.findViewById<TextView>(1).text = item.label
                v.findViewById<TextView>(3).text = item.count.toString()
                val all = item.hashes.all { it in selected }
                v.findViewById<TextView>(2).visibility = View.GONE
                // A long press on a month selects it all; a tap does as well once selecting.
                val toggleMonth = {
                    if (all) selected.removeAll(item.hashes.toSet()) else selected.addAll(item.hashes)
                    selecting = true
                    draw()
                }
                v.setOnLongClickListener { toggleMonth(); true }
                v.setOnClickListener { if (inSelection) toggleMonth() }
            }
            is Item.Alb -> {
                val a = item.album
                val by = byHash
                val cover = by[a.cover] ?: a.items.firstNotNullOfOrNull { by[it] }
                val img = v.findViewById<FaceImageView>(1)
                img.focus = a.focus
                if (img.scaleType != ImageView.ScaleType.MATRIX) img.scaleType = ImageView.ScaleType.CENTER_CROP
                img.clearColorFilter()
                if (cover != null) Thumbs.load(ctx, s, cover.stem, img, ctx.getDrawable(R.drawable.ic_image)?.also { it.setTint(ctx.col(R.color.muted)) }, ctx.dp(180))
                else { img.tag = null; img.setImageResource(R.drawable.ic_album); img.scaleType = ImageView.ScaleType.CENTER; img.setColorFilter(ctx.col(R.color.muted)) }
                v.findViewById<TextView>(2).text = a.name
                v.findViewById<TextView>(3).text = ctx.resources.getQuantityString(R.plurals.photos_count, a.items.count { it in by }, a.items.count { it in by })
                v.setOnClickListener { view = a.id; draw() }
            }
            is Item.Pic -> {
                val p = item.photo
                // In a person, the picture is centred on its face (and the face is marked, if wished).
                v.findViewById<FaceImageView>(1).apply {
                    val box = if (person) album?.focusIn?.get(p.hash) else null
                    mark = if (box != null) PeopleSettings.mark(ctx) else PeopleSettings.MARK_NONE
                    focus = box
                }
                Thumbs.load(ctx, s, p.stem, v.findViewById(1), android.graphics.drawable.ColorDrawable(ctx.col(R.color.panel2)), cellPx)
                val on = p.hash in selected
                v.findViewById<ImageView>(2).apply {
                    visibility = if (inSelection) View.VISIBLE else View.GONE
                    background = ctx.shape(if (on) ctx.col(R.color.accent) else 0x66000000, 12, if (on) 0 else 0xFFFFFFFF.toInt())
                    setColorFilter(if (on) ctx.col(R.color.accent_on) else 0)
                }
                v.alpha = if (on) 0.7f else 1f
                v.findViewById<ImageView>(4).visibility = if (p.video) View.VISIBLE else View.GONE
                v.setOnClickListener {
                    when {
                        inSelection -> toggle(p)
                        else -> Viewer(ctx, s, list(), item.index).show()
                    }
                }
                v.setOnLongClickListener { toggle(p); true }
            }
        }
    }

    private fun toggle(p: Photo) {
        if (!selected.add(p.hash)) selected.remove(p.hash)
        selecting = true
        draw()
    }

    /** The month under the first row on screen, for the scrubber's bubble. */
    private fun monthAt(position: Int): String? {
        var i = position.coerceIn(0, (items.size - 1).coerceAtLeast(0))
        while (i >= 0) { (items.getOrNull(i) as? Item.Month)?.let { return it.label }; i-- }
        return (items.firstOrNull { it is Item.Month } as? Item.Month)?.label
    }

    /**
     * A handle at the right edge that follows the scroll and can be dragged to jump through the
     * years: a bubble tells the month it is at.
     */
    private inner class Scrubber : View(ctx) {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = ctx.dp(14).toFloat(); color = ctx.col(R.color.accent_on); typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL) }
        private val yearText = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = ctx.dp(12).toFloat(); typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL); textAlign = Paint.Align.RIGHT }
        private var dragging = false
        private var dragY = 0f
        /** Scrolling just happened: the years and the month are shown for a moment. */
        private var active = false
        private val fade = Runnable { active = false; invalidate() }
        private val strip = ctx.dp(44)
        private val handleH = ctx.dp(56).toFloat()
        private val pad = ctx.dp(6).toFloat()
        /** Where each year starts, as a share of the scroll, worked out from the rows of each month. */
        private var years: List<Pair<String, Float>> = emptyList()
        private var yearsFor: List<Item>? = null

        init {
            grid.addOnScrollListener(object : RecyclerView.OnScrollListener() {
                override fun onScrolled(r: RecyclerView, dx: Int, dy: Int) {
                    if (dragging) return
                    active = true; removeCallbacks(fade); postDelayed(fade, 1300); invalidate()
                }
            })
        }

        // The height of everything, worked out from the rows of each month: the grid's own estimate
        // of it is rough, and the handle must stand where the month really is.
        private var model: List<Item>? = null
        private var monthPos = IntArray(0)
        private var monthY = FloatArray(0)
        private var total = 1f
        private var cell = 1f
        private val head get() = ctx.dp(52).toFloat()

        private fun build() {
            val cellNow = (grid.width - grid.paddingLeft - grid.paddingRight) / columns.toFloat()
            if (model === items && cellNow == cell) return
            model = items; cell = cellNow
            val pos = mutableListOf<Int>(); val ys = mutableListOf<Float>()
            var y = 0f
            items.forEachIndexed { i, item ->
                if (item is Item.Month) {
                    pos += i; ys += y
                    y += head + kotlin.math.ceil(item.count / columns.toDouble()).toFloat() * cell
                }
            }
            monthPos = pos.toIntArray(); monthY = ys.toFloatArray(); total = y + grid.paddingBottom
        }

        private fun range() = (total - grid.height).coerceAtLeast(1f)

        /** How far the first row on screen is from the top of everything. */
        private fun offset(): Float {
            build()
            val p = layout.findFirstVisibleItemPosition().coerceAtLeast(0)
            val m = monthPos.indexOfLast { it <= p }.coerceAtLeast(0)
            if (monthPos.isEmpty()) return 0f
            val inside = if (p == monthPos[m]) 0f else head + ((p - monthPos[m] - 1) / columns) * cell
            val top = layout.findViewByPosition(p)?.top ?: 0
            return monthY[m] + inside - top
        }

        private fun fraction() = (offset() / range()).coerceIn(0f, 1f)
        private fun travel() = height - handleH - 2 * pad

        private fun markYears() {
            build()
            if (yearsFor === items) return
            yearsFor = items
            var last = ""
            val out = mutableListOf<Pair<String, Float>>()
            monthPos.forEachIndexed { k, i ->
                val year = (items[i] as Item.Month).label.takeLast(4)
                if (year != last) { out += year to (monthY[k] / range()).coerceIn(0f, 1f); last = year }
            }
            years = out
        }

        override fun onTouchEvent(e: MotionEvent): Boolean {
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    if (e.x < width - strip) return false
                    snapped = -1; dragging = true; parent.requestDisallowInterceptTouchEvent(true)
                    jump(e.y)
                }
                MotionEvent.ACTION_MOVE -> if (dragging) jump(e.y)
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> { dragging = false; active = true; removeCallbacks(fade); postDelayed(fade, 1300); invalidate() }
            }
            return dragging
        }

        /** The month the finger is on while dragging: the grid goes to its start, and the handle sits on it. */
        private var snapped = -1

        private fun jump(y: Float) {
            dragY = y
            build()
            if (monthPos.isEmpty()) return
            val f = ((y - pad - handleH / 2) / travel()).coerceIn(0f, 1f)
            val at = f * range()
            val m = monthY.indexOfLast { it <= at }.coerceAtLeast(0)
            if (m != snapped) {
                snapped = m
                performHapticFeedback(android.view.HapticFeedbackConstants.CLOCK_TICK)
                grid.stopScroll()
                layout.scrollToPositionWithOffset(monthPos[m], 0)
            }
            invalidate()
        }

        private fun pill(c: Canvas, label: String, right: Float, mid: Float) {
            val w = text.measureText(label) + ctx.dp(28)
            val h = ctx.dp(40).toFloat()
            paint.color = ctx.col(R.color.accent); paint.alpha = 255
            c.drawRoundRect(RectF(right - w, mid - h / 2, right, mid + h / 2), h / 2, h / 2, paint)
            c.drawText(label, right - w + ctx.dp(14), mid + text.textSize / 3, text)
        }

        override fun onDraw(c: Canvas) {
            build()
            if (range() < ctx.dp(200)) return
            // Dragging: the handle sits on the month the grid went to; else it follows the scroll.
            val f = if (dragging && snapped >= 0) (monthY[snapped] / range()).coerceIn(0f, 1f) else fraction()
            val top = pad + f * travel()
            val x = width - ctx.dp(12).toFloat()
            val showing = dragging || active
            if (dragging) {
                // The rail: a month is a dot, a year a label; the finger picks among them.
                paint.color = ctx.col(R.color.panel); paint.alpha = 215
                c.drawRoundRect(RectF(width - strip.toFloat(), pad, width.toFloat() - ctx.dp(2), height - pad), ctx.dp(18).toFloat(), ctx.dp(18).toFloat(), paint)
                paint.color = ctx.col(R.color.muted); paint.alpha = 150
                var lastDot = -1000f
                monthY.forEach { my ->
                    val y = pad + (my / range()).coerceIn(0f, 1f) * travel() + handleH / 2
                    if (y - lastDot >= ctx.dp(7)) { c.drawCircle(x, y, ctx.dp(1.5f).toFloat(), paint); lastDot = y }
                }
            }
            if (showing) {
                markYears()
                yearText.color = ctx.col(if (dragging) R.color.text else R.color.muted)
                var lastY = -1000f
                years.forEach { (year, share) ->
                    val y = pad + share * travel() + handleH / 2
                    if (y - lastY < ctx.dp(26)) return@forEach
                    lastY = y
                    if (!dragging) {
                        val w = yearText.measureText(year)
                        paint.color = ctx.col(R.color.panel); paint.alpha = 225
                        c.drawRoundRect(RectF(x - ctx.dp(16) - w - ctx.dp(6), y - ctx.dp(11), x - ctx.dp(4), y + ctx.dp(11)), ctx.dp(11).toFloat(), ctx.dp(11).toFloat(), paint)
                    }
                    c.drawText(year, x - ctx.dp(10), y + yearText.textSize / 3, yearText)
                }
            }
            paint.color = ctx.col(if (dragging) R.color.accent else R.color.muted)
            paint.alpha = if (dragging) 255 else 140
            c.drawRoundRect(RectF(x - ctx.dp(3), top, x + ctx.dp(3), top + handleH), ctx.dp(3).toFloat(), ctx.dp(3).toFloat(), paint)
            if (showing) {
                val label = if (dragging && snapped >= 0) (items[monthPos[snapped]] as Item.Month).label
                    else monthAt(layout.findFirstVisibleItemPosition()) ?: return
                if (dragging) pill(c, label, width - strip.toFloat() - ctx.dp(8), top + handleH / 2)
                else pill(c, label, width - ctx.dp(16).toFloat(), ctx.dp(34).toFloat())
            }
        }
    }

    // ---- Albums ---------------------------------------------------------------------------

    private fun change(work: (AmanaClient) -> Unit) =
        Node.async(ctx, work) { r -> r.onFailure { ctx.toast(Node.message(it)) }; reload() }

    private fun newAlbum(with: List<String> = emptyList()) {
        val s = space ?: return
        ctx.askText(ctx.s(R.string.photos_new_album), "", ctx.s(R.string.photos_create)) { name ->
            Node.async(ctx, { c -> Library.create(ctx, c, s, name, with) }) { r ->
                r.onFailure { ctx.toast(Node.message(it)) }
                r.onSuccess { selected.clear(); selecting = false; view = if (with.isEmpty()) "albums" else view }
                reload()
            }
        }
    }

    /** What changed on the node is read again, whatever was read a moment ago. */
    private fun reload() { lastRefresh = 0; load() }

    /** The albums to put the chosen pictures in, with their covers; the ones that already have them all are marked. */
    private fun addToAlbum() {
        val s = space ?: return
        val hashes = selected.toList()
        val dialog = Dialog(ctx).apply { requestWindowFeature(Window.FEATURE_NO_TITLE) }
        val sheet = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ctx.dp(8), ctx.dp(14), ctx.dp(8), ctx.dp(20))
            background = ctx.shape(ctx.col(R.color.panel), 24)
        }
        sheet.addView(ctx.muted(ctx.resources.getQuantityString(R.plurals.photos_add_title, hashes.size, hashes.size), 12f).apply { setPadding(ctx.dp(14), 0, 0, ctx.dp(6)) })
        fun row(lead: View, title: String, note: String?, enabled: Boolean, onTap: () -> Unit) = LinearLayout(ctx).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ctx.dp(14), ctx.dp(8), ctx.dp(14), ctx.dp(8))
            alpha = if (enabled) 1f else 0.5f
            if (enabled) { background = ctx.pressable(0, 14); isClickable = true; setOnClickListener { dialog.dismiss(); onTap() } }
            addView(lead)
            addView(LinearLayout(ctx).apply {
                orientation = LinearLayout.VERTICAL
                addView(ctx.text(title, 15f))
                if (note != null) addView(ctx.muted(note, 12f))
            }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(12) })
        }
        sheet.addView(row(FrameLayout(ctx).apply {
            background = ctx.shape(ctx.col(R.color.accent_soft), 10)
            addView(ctx.icon(R.drawable.ic_plus, R.color.accent, 22).apply { layoutParams = FrameLayout.LayoutParams(ctx.dp(22), ctx.dp(22), Gravity.CENTER) })
            layoutParams = LinearLayout.LayoutParams(ctx.dp(52), ctx.dp(52))
        }, ctx.s(R.string.photos_new_album_menu), null, true) { newAlbum(hashes) })
        val by = byHash
        albums.forEach { a ->
            val already = hashes.all { it in a.items }
            val thumb = ImageView(ctx).apply {
                scaleType = ImageView.ScaleType.CENTER_CROP
                background = ctx.shape(ctx.col(R.color.panel2), 10)
                clipToOutline = true; outlineProvider = android.view.ViewOutlineProvider.BACKGROUND
                layoutParams = LinearLayout.LayoutParams(ctx.dp(52), ctx.dp(52))
            }
            (by[a.cover] ?: a.items.firstNotNullOfOrNull { by[it] })?.let { Thumbs.load(ctx, s, it.stem, thumb, null, 160) }
            val count = ctx.resources.getQuantityString(R.plurals.photos_count, a.items.count { it in by }, a.items.count { it in by })
            sheet.addView(row(thumb, a.name, if (already) ctx.s(R.string.photos_already_in, count) else count, !already) {
                selected.clear(); selecting = false
                change { c ->
                    Library.update(ctx, c, s, a.id) { fresh ->
                        val merged = fresh.items + hashes.filter { it !in fresh.items }
                        fresh.copy(items = merged, cover = fresh.cover ?: merged.firstOrNull())
                    }
                }
                ctx.toast(ctx.resources.getQuantityString(R.plurals.photos_added_to, hashes.size, hashes.size, a.name))
            })
        }
        dialog.setContentView(ScrollViewOf(sheet))
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        dialog.show()
    }

    private fun ScrollViewOf(v: View) = android.widget.ScrollView(ctx).apply { addView(v) }

    private fun removeFromAlbum() {
        val s = space ?: return
        val a = album ?: return
        val gone = selected.toSet()
        selected.clear(); selecting = false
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
            ctx.s(R.string.photos_menu_rename) to { ctx.askText(ctx.s(R.string.photos_rename_album), a.name, ctx.s(R.string.photos_menu_rename)) { n -> change { c -> Library.update(ctx, c, s, a.id) { it.copy(name = n) } } } },
            ctx.s(R.string.photos_menu_delete_album) to {
                ctx.confirm(ctx.s(R.string.photos_delete_album_title, a.name), ctx.s(R.string.photos_delete_album_message), ctx.s(R.string.photos_delete)) {
                    view = "albums"; change { c -> Library.delete(c, s, a) }
                }
            },
        ))
    }

    /** What was said about the persons is written; they are read again, and the screen goes back to the list. */
    private fun corrected(work: (AmanaClient, String) -> Unit, back: Boolean = true) {
        val s = space ?: return
        Node.async(ctx, { c -> work(c, s) }) { r ->
            r.onFailure { ctx.toast(Node.message(it)) }
            people = null
            if (back && view?.startsWith(Library.PERSON) == true) view = "people"
            draw()
        }
    }

    private fun personMenu(a: Album) {
        val face = a.face ?: return
        ctx.menu(a.name, listOf(
            ctx.s(R.string.person_menu_rename) to {
                ctx.askText(ctx.s(R.string.person_rename_title), if (a.named) a.name else "", ctx.s(R.string.photos_menu_rename)) { n ->
                    corrected({ c, s -> Library.nameFace(c, s, face, n) }, back = false)
                }
            },
            ctx.s(R.string.person_menu_merge) to {
                choosePerson(ctx.s(R.string.person_merge_title), a) { other -> corrected({ c, s -> Library.mergeFaces(c, s, face, other.face ?: return@corrected) }) }
            },
        ))
    }

    /** The persons, with their covers, to choose one (not `except`). */
    private fun choosePerson(title: String, except: Album, onPick: (Album) -> Unit) {
        val s = space ?: return
        val dialog = Dialog(ctx).apply { requestWindowFeature(Window.FEATURE_NO_TITLE) }
        val sheet = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ctx.dp(8), ctx.dp(14), ctx.dp(8), ctx.dp(20))
            background = ctx.shape(ctx.col(R.color.panel), 24)
        }
        sheet.addView(ctx.muted(title, 12f).apply { setPadding(ctx.dp(14), 0, 0, ctx.dp(6)) })
        val by = byHash
        people.orEmpty().filter { it.id != except.id }.forEach { p ->
            val thumb = FaceImageView(ctx).apply {
                background = ctx.shape(ctx.col(R.color.panel2), 26)
                clipToOutline = true; outlineProvider = android.view.ViewOutlineProvider.BACKGROUND
                layoutParams = LinearLayout.LayoutParams(ctx.dp(52), ctx.dp(52))
                focus = p.focus
            }
            by[p.cover]?.let { Thumbs.load(ctx, s, it.stem, thumb, null, 160) }
            sheet.addView(LinearLayout(ctx).apply {
                gravity = Gravity.CENTER_VERTICAL
                setPadding(ctx.dp(14), ctx.dp(8), ctx.dp(14), ctx.dp(8))
                background = ctx.pressable(0, 14); isClickable = true
                setOnClickListener { dialog.dismiss(); onPick(p) }
                addView(thumb)
                addView(LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(ctx.text(p.name, 15f))
                    addView(ctx.muted(ctx.resources.getQuantityString(R.plurals.photos_count, p.items.size, p.items.size), 12f))
                }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(12) })
            })
        }
        dialog.setContentView(ScrollViewOf(sheet))
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        dialog.show()
    }

    /** The faces of the open person in the chosen pictures. */
    private fun selectedFaces(): List<String> {
        val a = album ?: return emptyList()
        return selected.flatMap { a.faces[it].orEmpty() }
    }

    /** The faces of the chosen pictures are another person's. */
    private fun moveSelectedFaces() {
        val a = album ?: return
        val faces = selectedFaces()
        if (faces.isEmpty()) return
        choosePerson(ctx.s(R.string.person_move_title), a) { to ->
            val target = to.face ?: return@choosePerson
            selected.clear(); selecting = false
            corrected({ c, s -> Library.moveFaces(c, s, faces, target) })
        }
    }

    /** The faces of the chosen pictures are nobody's (a mistake of the detector, or not wanted). */
    private fun removeSelectedFaces() {
        val faces = selectedFaces()
        if (faces.isEmpty()) return
        ctx.confirm(ctx.s(R.string.person_remove_title), ctx.s(R.string.person_remove_message), ctx.s(R.string.person_remove)) {
            selected.clear(); selecting = false
            corrected({ c, s -> Library.moveFaces(c, s, faces, null) })
        }
    }

    private fun deleteSelected() {
        val s = space ?: return
        val victims = photos.filter { it.hash in selected }
        ctx.confirm(ctx.resources.getQuantityString(R.plurals.photos_delete_title, victims.size, victims.size), ctx.s(R.string.photos_delete_message), ctx.s(R.string.photos_delete)) {
            selected.clear(); selecting = false
            change { c -> Library.deleteAll(c, s, victims.map { it.path }) }
        }
    }
}

private const val SPANS = 840
private const val MIN_COLUMNS = 2
private const val MAX_COLUMNS = 8
