package fr.sentiens.amana.gallery

import fr.sentiens.amana.*
import fr.sentiens.amana.core.*
import fr.sentiens.amana.ui.*
import android.app.Dialog
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import uniffi.amana_ffi.AmanaClient

/** What is done to albums and persons from the gallery: the dialogs, and the writes on the node. */
class AlbumActions(private val ctx: MainActivity, private val host: Host) {

    /** What the actions read of the screen, and the few things they change in it. */
    interface Host {
        val space: String?
        val albums: List<Album>
        val people: List<Album>?
        val album: Album?
        val photos: List<Photo>
        val byHash: Map<String, Photo>
        val selected: Set<String>
        fun endSelection()
        fun show(view: String)
        fun reload()
        /** The persons were written; they are read again, and with `back` the screen goes back to their list. */
        fun peopleChanged(back: Boolean)
    }

    private val space get() = host.space
    private val albums get() = host.albums
    private val people get() = host.people
    private val album get() = host.album
    private val photos get() = host.photos
    private val byHash get() = host.byHash
    private val selected get() = host.selected

    private fun change(work: (AmanaClient) -> Unit) =
        Node.async(ctx, work) { r -> r.onFailure { ctx.toast(Node.message(it)) }; host.reload() }

    fun newAlbum(with: List<String> = emptyList()) {
        val s = space ?: return
        ctx.askText(ctx.s(R.string.photos_new_album), "", ctx.s(R.string.photos_create)) { name ->
            Node.async(ctx, { c -> Library.create(ctx, c, s, name, with) }) { r ->
                r.onFailure { ctx.toast(Node.message(it)) }
                r.onSuccess { host.endSelection(); if (with.isEmpty()) host.show("albums") }
                host.reload()
            }
        }
    }

    /** The albums to put the chosen pictures in, with their covers; the ones that already have them all are marked. */
    fun addToAlbum() {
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
                host.endSelection()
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

    fun removeFromAlbum() {
        val s = space ?: return
        val a = album ?: return
        val gone = selected.toSet()
        host.endSelection()
        change { c ->
            Library.update(ctx, c, s, a.id) { fresh ->
                val rest = fresh.items.filter { it !in gone }
                fresh.copy(items = rest, cover = if (fresh.cover in gone) rest.firstOrNull() else fresh.cover)
            }
        }
    }

    fun albumMenu(a: Album) {
        val s = space ?: return
        ctx.menu(a.name, listOf(
            ctx.s(R.string.photos_menu_rename) to { ctx.askText(ctx.s(R.string.photos_rename_album), a.name, ctx.s(R.string.photos_menu_rename)) { n -> change { c -> Library.update(ctx, c, s, a.id) { it.copy(name = n) } } } },
            ctx.s(R.string.photos_menu_delete_album) to {
                ctx.confirm(ctx.s(R.string.photos_delete_album_title, a.name), ctx.s(R.string.photos_delete_album_message), ctx.s(R.string.photos_delete)) {
                    host.show("albums"); change { c -> Library.delete(c, s, a) }
                }
            },
        ))
    }

    /** What was said about the persons is written; they are read again, and the screen goes back to the list. */
    private fun corrected(work: (AmanaClient, String) -> Unit, back: Boolean = true) {
        val s = space ?: return
        Node.async(ctx, { c -> work(c, s) }) { r ->
            r.onFailure { ctx.toast(Node.message(it)) }
            host.peopleChanged(back)
        }
    }

    fun personMenu(a: Album) {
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
    fun moveSelectedFaces() {
        val a = album ?: return
        val faces = selectedFaces()
        if (faces.isEmpty()) return
        choosePerson(ctx.s(R.string.person_move_title), a) { to ->
            val target = to.face ?: return@choosePerson
            host.endSelection()
            corrected({ c, s -> Library.moveFaces(c, s, faces, target) })
        }
    }

    /** The faces of the chosen pictures are nobody's (a mistake of the detector, or not wanted). */
    fun removeSelectedFaces() {
        val faces = selectedFaces()
        if (faces.isEmpty()) return
        ctx.confirm(ctx.s(R.string.person_remove_title), ctx.s(R.string.person_remove_message), ctx.s(R.string.person_remove)) {
            host.endSelection()
            corrected({ c, s -> Library.moveFaces(c, s, faces, null) })
        }
    }

    fun deleteSelected() {
        val s = space ?: return
        val victims = photos.filter { it.hash in selected }
        ctx.confirm(ctx.resources.getQuantityString(R.plurals.photos_delete_title, victims.size, victims.size), ctx.s(R.string.photos_delete_message), ctx.s(R.string.photos_delete)) {
            host.endSelection()
            change { c -> Library.deleteAll(c, s, victims.map { it.path }) }
        }
    }
}
