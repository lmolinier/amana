package fr.sentiens.amana

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.provider.DocumentsContract
import android.view.View
import android.widget.CheckBox
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import kotlin.concurrent.thread

/** The node to talk to, this phone's key, and the photo backup. */
class SettingsScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private val photos = PhotoSettings(ctx)
    private val status: TextView = ctx.muted("")
    private val photoStatus: TextView = ctx.muted(photos.lastRun)
    private val ticket = ctx.field("amana-peer:…", Config.loadTicket(ctx) ?: "", multiline = true)
    private val key = ctx.text("", 12f, R.color.muted).apply { setTextIsSelectable(true); typeface = android.graphics.Typeface.MONOSPACE }
    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    override val root: View = ScrollView(ctx).apply { addView(column) }

    private fun gap() = LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(12) }
    private fun title(s: String) = ctx.text(s, 17f, display = true).apply { setPadding(0, 0, 0, ctx.dp(6)) }
    private fun note(s: String) = ctx.muted(s, 13f).apply { setPadding(0, 0, 0, ctx.dp(8)) }

    init {
        column.addView(ctx.heading("Settings").apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) })

        // --- Node ---
        val copy = ctx.pill("Copy the key") {
            (ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("amana key", key.text))
            ctx.toast("Key copied")
        }
        val connect = ctx.pill("Save and connect", true) {
            val text = ticket.text.toString()
            status.text = "Connecting…"
            thread {
                val r = runCatching { Config.saveTicket(ctx, text); Node.reset(); Config.connect(ctx).spaces().size }
                ctx.runOnUiThread { status.text = r.fold({ "Connected: $it space(s)." }, { "Failed: ${Node.message(it)}" }) }
            }
        }
        column.addView(ctx.card(
            title("Node"),
            note("Paste the ticket of your node (amana net info)."),
            ticket,
            ctx.text("This phone's key", 13f, R.color.muted).apply { setPadding(0, ctx.dp(14), 0, ctx.dp(4)) },
            note("Authorize it on the node: amana remote authorize <key> --label phone"),
            key,
            LinearLayout(ctx).apply {
                setPadding(0, ctx.dp(12), 0, 0)
                addView(connect); addView(copy, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = ctx.dp(8) })
            },
            status.apply { setPadding(0, ctx.dp(8), 0, 0) },
        ), gap())

        // --- Photo backup ---
        val enabled = Switch(ctx).apply { text = "Back up photos automatically"; isChecked = photos.enabled; setTextColor(ctx.col(R.color.text)); textSize = 15f }
        val space = ctx.field("Space", photos.space)
        val wifi = CheckBox(ctx).apply { text = "On Wi-Fi only"; isChecked = photos.wifiOnly; setTextColor(ctx.col(R.color.text)) }
        val videos = CheckBox(ctx).apply { text = "Include videos"; isChecked = photos.videos; setTextColor(ctx.col(R.color.text)) }
        fun apply() {
            photos.space = space.text.toString(); photos.wifiOnly = wifi.isChecked
            photos.videos = videos.isChecked; photos.enabled = enabled.isChecked
            PhotoSync.apply(ctx)
        }
        enabled.setOnCheckedChangeListener { _, on ->
            if (on && !PhotoSync.hasPermission(ctx)) ctx.requestPermissions(PhotoSync.permissions(), 1)
            apply(); photoStatus.text = if (on) "Backup is on." else "Backup is off."
        }
        wifi.setOnCheckedChangeListener { _, _ -> apply() }
        videos.setOnCheckedChangeListener { _, _ -> apply() }
        space.setOnFocusChangeListener { _, focus -> if (!focus) apply() }
        val now = ctx.pill("Back up now") {
            apply()
            if (!PhotoSync.hasPermission(ctx)) ctx.requestPermissions(PhotoSync.permissions(), 1)
            else { PhotoSync.runNow(ctx); photoStatus.text = "Started: see the result here in a moment." }
        }
        column.addView(ctx.card(
            title("Photo backup"),
            note("New photos and videos of this phone are uploaded to a space of the node, as album/year/month/name. They appear in Photos."),
            enabled,
            ctx.text("Space", 13f, R.color.muted).apply { setPadding(0, ctx.dp(12), 0, ctx.dp(4)) },
            space, wifi, videos,
            LinearLayout(ctx).apply { setPadding(0, ctx.dp(8), 0, 0); addView(now) },
            photoStatus.apply { setPadding(0, ctx.dp(8), 0, 0) },
        ), gap())

        // --- Files app ---
        column.addView(ctx.card(
            title("Files app"),
            note("Your spaces also appear as a folder in the system file picker, for any app."),
            LinearLayout(ctx).apply {
                addView(ctx.pill("Open Amana in Files") {
                    val uri = DocumentsContract.buildRootUri(AmanaDocumentsProvider.AUTHORITY, AmanaDocumentsProvider.ROOT_ID)
                    runCatching { ctx.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, DocumentsContract.Root.MIME_TYPE_ITEM)) }
                        .onFailure { ctx.toast("Open the Files app and choose Amana in its menu.") }
                })
            },
        ), gap())

        thread {
            val k = runCatching { Config.deviceKey(ctx) }
            ctx.runOnUiThread { key.text = k.getOrElse { it.message ?: "error" }; copy.isEnabled = k.isSuccess }
        }
    }

    override fun onShow() { photoStatus.text = photos.lastRun.ifEmpty { photoStatus.text.toString() } }
}
