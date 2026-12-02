package fr.sentiens.amana

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.os.Bundle
import android.provider.DocumentsContract
import android.text.InputType
import android.widget.Button
import android.widget.CheckBox
import android.widget.Switch
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.concurrent.thread

class MainActivity : Activity() {
    private lateinit var ticket: EditText
    private lateinit var status: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pad = (16 * resources.displayMetrics.density).toInt()
        val column = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(pad, pad, pad, pad) }

        fun label(text: String) = TextView(this).apply { this.text = text; textSize = 16f; setPadding(0, pad, 0, 0) }
        fun note(text: String) = TextView(this).apply { this.text = text; textSize = 12f }

        column.addView(label("Node ticket"))
        ticket = EditText(this).apply {
            hint = "amana-peer:…"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
            setText(Config.loadTicket(this@MainActivity) ?: "")
        }
        column.addView(ticket)

        column.addView(label("This phone's key"))
        column.addView(note("Authorize it on the node: amana remote authorize <key> --label phone"))
        val key = TextView(this).apply { textSize = 12f; setTextIsSelectable(true); typeface = android.graphics.Typeface.MONOSPACE }
        column.addView(key)
        val copy = Button(this).apply { text = "Copy the key"; isEnabled = false }
        column.addView(copy)

        val connect = Button(this).apply { text = "Save and connect" }
        column.addView(connect)
        val open = Button(this).apply { text = "Open Amana in Files" }
        column.addView(open)
        status = note("")
        column.addView(status)

        // --- Photo backup ---------------------------------------------------------------
        val photos = PhotoSettings(this)
        column.addView(label("Photo backup"))
        column.addView(note("New photos and videos of this phone are uploaded to a space of the node, as album/year/month/name."))
        val enabled = Switch(this).apply { text = "Back up photos automatically"; isChecked = photos.enabled }
        column.addView(enabled)
        val space = EditText(this).apply { hint = "Space"; setText(photos.space); setSingleLine() }
        column.addView(space)
        val wifi = CheckBox(this).apply { text = "On Wi-Fi only"; isChecked = photos.wifiOnly }
        column.addView(wifi)
        val videos = CheckBox(this).apply { text = "Include videos"; isChecked = photos.videos }
        column.addView(videos)
        val now = Button(this).apply { text = "Back up now" }
        column.addView(now)
        val photoStatus = note(photos.lastRun)
        column.addView(photoStatus)

        fun saveAndApply() {
            photos.space = space.text.toString()
            photos.wifiOnly = wifi.isChecked
            photos.videos = videos.isChecked
            photos.enabled = enabled.isChecked
            PhotoSync.apply(this)
        }
        enabled.setOnCheckedChangeListener { _, on ->
            if (on && !PhotoSync.hasPermission(this)) requestPermissions(PhotoSync.permissions(), 1)
            saveAndApply()
            photoStatus.text = if (on) "Backup is on." else "Backup is off."
        }
        wifi.setOnCheckedChangeListener { _, _ -> saveAndApply() }
        videos.setOnCheckedChangeListener { _, _ -> saveAndApply() }
        now.setOnClickListener {
            saveAndApply()
            if (!PhotoSync.hasPermission(this)) requestPermissions(PhotoSync.permissions(), 1)
            else { PhotoSync.runNow(this); photoStatus.text = "Started: see the result here in a moment." }
        }
        setContentView(android.widget.ScrollView(this).apply { addView(column) })

        thread {
            val k = runCatching { Config.deviceKey(this) }
            runOnUiThread {
                key.text = k.getOrElse { it.message ?: "error" }
                copy.isEnabled = k.isSuccess
            }
        }
        copy.setOnClickListener {
            (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager)
                .setPrimaryClip(ClipData.newPlainText("amana key", key.text))
        }
        connect.setOnClickListener {
            val text = ticket.text.toString()
            status.text = "Connecting…"
            thread {
                val r = runCatching {
                    Config.saveTicket(this, text)
                    Config.connect(this).spaces().size
                }
                runOnUiThread {
                    status.text = r.fold({ "Connected: $it space(s)." }, { "Failed: ${it.message}" })
                }
            }
        }
        column.postDelayed(object : Runnable {
            override fun run() { photoStatus.text = photos.lastRun.ifEmpty { photoStatus.text.toString() }; column.postDelayed(this, 3000) }
        }, 3000)
        open.setOnClickListener {
            val uri = DocumentsContract.buildRootUri(AmanaDocumentsProvider.AUTHORITY, AmanaDocumentsProvider.ROOT_ID)
            runCatching {
                startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, DocumentsContract.Root.MIME_TYPE_ITEM))
            }.onFailure { status.text = "Open the Files app and choose Amana in its menu." }
        }
    }
}
