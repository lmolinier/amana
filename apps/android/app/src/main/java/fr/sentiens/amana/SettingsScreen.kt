package fr.sentiens.amana

import android.content.Intent
import android.provider.DocumentsContract
import android.view.View
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.concurrent.thread

/**
 * What belongs to the app on this phone, the same for every account: local copies, caches, the
 * system file picker, security. The accounts are in the menu at the top right, and what belongs
 * to one of them in its own settings ([AccountSettings]). The photo backup has its own tab.
 */
class SettingsScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private val localCount = ctx.muted("", 12f).apply { setPadding(0, ctx.dp(6), 0, 0) }
    private val cacheLines = HashMap<CacheSettings.Kind, TextView>()
    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    override val root: View = ScrollView(ctx).apply { addView(column) }

    private fun gap() = ctx.cardGap()
    private fun title(s: String) = ctx.cardTitle(s)
    private fun note(s: String) = ctx.cardNote(s)

    init {
        column.addView(ctx.heading(ctx.s(R.string.settings_title)).apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) })

        column.addView(ctx.muted(ctx.s(R.string.settings_note), 13f).apply { setPadding(ctx.dp(4), 0, 0, 0) })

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

    override fun onShow() = drawCaches()
}
