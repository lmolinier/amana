package fr.sentiens.amana

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.provider.DocumentsContract
import android.view.View
import com.google.zxing.integration.android.IntentIntegrator
import android.widget.CheckBox
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import kotlin.concurrent.thread

/** Connecting to the node (pairing code, or by hand), and the photo backup. */
class SettingsScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private val photos = PhotoSettings(ctx)
    private val status: TextView = ctx.muted("")
    private val photoStatus: TextView = ctx.muted(photos.lastRun)
    private val ticket = ctx.field("amana-peer:…", Config.loadTicket(ctx) ?: "", multiline = true)
    private val key = ctx.text("", 12f, R.color.muted).apply { setTextIsSelectable(true); typeface = android.graphics.Typeface.MONOSPACE }
    private var pairFromScan: (String) -> Unit = {}
    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    override val root: View = ScrollView(ctx).apply { addView(column) }

    private fun gap() = LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(12) }
    private fun title(s: String) = ctx.text(s, 17f, display = true).apply { setPadding(0, 0, 0, ctx.dp(6)) }
    private fun note(s: String) = ctx.muted(s, 13f).apply { setPadding(0, 0, 0, ctx.dp(8)) }

    init {
        column.addView(ctx.heading("Settings").apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) })

        // --- Connect with a pairing code ---
        val code = ctx.field("amana-pair:…", multiline = true)
        val pairStatus = ctx.muted("")
        val passphrase = ctx.field("Passphrase").apply {
            inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        fun pairWith(text: String) {
            pairStatus.text = "Connecting…"
            thread {
                val r = runCatching { val account = Config.pairWith(ctx, text); Node.reset(); account }
                ctx.runOnUiThread {
                    r.onSuccess {
                        code.setText("")
                        ticket.setText(Config.loadTicket(ctx) ?: "")
                        pairStatus.text = "Connected to the account “$it”."
                        ctx.show(0)
                    }.onFailure {
                        pairStatus.text = if (it is uniffi.amana_ffi.AmanaException.NotAuthorized)
                            "The node expects no pairing code: it may have expired. Ask for a new one."
                        else "Failed: ${Node.message(it)}"
                    }
                }
            }
        }
        // What was scanned or pasted is an invitation to create an account, or a code to connect
        // this phone to an existing one.
        fun connectWith(text: String) {
            val invitation = Config.invitation(text)
            if (invitation == null) { pairWith(text); return }
            ctx.askNewPassphrase("Create your account", "Create") { passphrase ->
                pairStatus.text = "Creating the account…"
                thread {
                    val r = runCatching { val e = Config.enrollWith(ctx, invitation, passphrase); Node.reset(); e }
                    ctx.runOnUiThread {
                        r.onSuccess { e ->
                            code.setText("")
                            ticket.setText(Config.loadTicket(ctx) ?: "")
                            pairStatus.text = "Account “${e.account}” created."
                            ctx.showSecretOnce(
                                "Recovery phrase",
                                "Write these 24 words down and keep them safe: they recover your account if you forget your passphrase. They are shown only once.",
                                e.recoveryPhrase,
                            ) { ctx.show(0) }
                        }.onFailure { pairStatus.text = "Failed: ${Node.message(it)}" }
                    }
                }
            }
        }
        pairFromScan = { text -> code.setText(text); connectWith(text) }
        val scan = ctx.pill("Scan the code", true) {
            IntentIntegrator(ctx).setPrompt("Scan the pairing code shown on the web page").setBeepEnabled(false)
                .setOrientationLocked(false).setDesiredBarcodeFormats(IntentIntegrator.QR_CODE).initiateScan()
        }
        val pairNow = ctx.pill("Connect") { connectWith(code.text.toString()) }
        val unlock = ctx.pill("Unlock") {
            val pass = passphrase.text.toString()
            pairStatus.text = "Unlocking…"
            thread {
                val r = runCatching { Node.reset(); Config.connect(ctx).unlock(pass) }
                ctx.runOnUiThread {
                    passphrase.setText("")
                    pairStatus.text = r.fold({ "Account unlocked." }, { "Failed: ${Node.message(it)}" })
                }
            }
        }
        column.addView(ctx.card(
            title("Connect this phone"),
            note("Scan an invitation to create your account, or the code of “Connect a phone” (web page, Devices; or amana remote pair on the node) to connect to your account. Both work once. You can also paste the text."),
            code,
            LinearLayout(ctx).apply { setPadding(0, ctx.dp(12), 0, 0); addView(scan); addView(pairNow, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = ctx.dp(8) }) },
            ctx.text("After the node restarted", 13f, R.color.muted).apply { setPadding(0, ctx.dp(14), 0, ctx.dp(4)) },
            note("Your account stays locked until you give its passphrase."),
            passphrase,
            LinearLayout(ctx).apply { setPadding(0, ctx.dp(12), 0, 0); addView(unlock) },
            pairStatus.apply { setPadding(0, ctx.dp(8), 0, 0) },
        ), gap())

        // --- Node, by hand ---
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
            title("Advanced: connect by hand"),
            note("Paste the ticket of your node (amana net info), then authorize the key below on the node."),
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

        // --- Connection diagnostics ---
        val report = ctx.text("", 12f, R.color.muted).apply { setTextIsSelectable(true); typeface = android.graphics.Typeface.MONOSPACE }
        val test = ctx.pill("Test the connection", true) {
            report.text = "Connecting… (up to a minute)"
            thread {
                val text = runCatching { Config.diagnosis(ctx) }.getOrElse { "Failed: ${it.message}" }
                ctx.runOnUiThread { report.text = text }
            }
        }
        val copyReport = ctx.pill("Copy") {
            (ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("amana diagnostics", report.text))
            ctx.toast("Copied")
        }
        column.addView(ctx.card(
            title("Connection diagnostics"),
            note("Which network the phone is on, where the node is looked for (addresses, relay), whether the relay accepts the app, and the path taken. The last connections, including those of the photo backup, are listed."),
            LinearLayout(ctx).apply { addView(test); addView(copyReport, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = ctx.dp(8) }) },
            report.apply { setPadding(0, ctx.dp(10), 0, 0) },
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

    override fun onResult(requestCode: Int, resultCode: Int, data: Intent?) {
        IntentIntegrator.parseActivityResult(requestCode, resultCode, data)?.contents?.let(pairFromScan)
    }

    override fun onShow() { photoStatus.text = photos.lastRun.ifEmpty { photoStatus.text.toString() } }
}
