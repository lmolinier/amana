package fr.sentiens.amana.ui

import fr.sentiens.amana.core.*
import fr.sentiens.amana.*
import uniffi.amana_ffi.invitationToken
import android.content.Intent
import android.text.InputType
import android.text.method.PasswordTransformationMethod
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.lifecycle.ViewModelProvider
import com.google.zxing.integration.android.IntentIntegrator

/**
 * The login page, full screen, without the tabs: shown when the phone has no account, and to add
 * another one. A slowly moving background and one plain box: server, account, passphrase. The QR
 * code is one tap away; the node's own address and the codes are in the advanced connection.
 */
class LoginScreen(a: MainActivity) : Screen(a) {
    private val column = LinearLayout(act).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER_HORIZONTAL
        setPadding(act.dp(20), act.dp(24), act.dp(20), act.dp(24))
    }
    private val scroll = ScrollView(act).apply { isFillViewport = true; addView(column, FrameLayout.LayoutParams(-1, -2)) }
    override val root: View = FrameLayout(act).apply {
        addView(LoginBackdrop(act), FrameLayout.LayoutParams(-1, -1))
        addView(scroll, FrameLayout.LayoutParams(-1, -1))
    }

    private val server = act.field(act.s(R.string.login_server_hint)).apply { setPadding(act.dp(13), act.dp(12), act.dp(13), act.dp(12)) }
    private val account = act.field(act.s(R.string.login_account)).apply {
        importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_YES
        setAutofillHints(View.AUTOFILL_HINT_USERNAME)
    }
    private val passphrase = act.field(act.s(R.string.login_passphrase)).apply {
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_YES
        setAutofillHints(View.AUTOFILL_HINT_PASSWORD)
        setPadding(act.dp(13), act.dp(12), act.dp(52), act.dp(12))
    }
    private val peer = act.field(act.s(R.string.login_peer_hint), multiline = true)
    private val code = act.field(act.s(R.string.login_code_hint), multiline = true)
    private val status = act.muted("").apply { gravity = Gravity.CENTER }

    private val back = act.text(act.s(R.string.dialog_cancel), 14f, R.color.muted).apply {
        gravity = Gravity.CENTER; setPadding(0, act.dp(14), 0, act.dp(8))
        setOnClickListener { act.closeLogin() }
    }
    /** The brand's logo (its mark and its name), light or dark with the theme. */
    private val title = ImageView(act).apply {
        setImageResource(R.drawable.logo_horizontal)
        adjustViewBounds = true
        contentDescription = act.s(R.string.app_name)
    }
    private val advancedBody = LinearLayout(act).apply { orientation = LinearLayout.VERTICAL; visibility = View.GONE }
    private var required = true
    private val vm = ViewModelProvider(act)[LoginViewModel::class.java]
    private val advancedLink = act.text(act.s(R.string.login_advanced), 12f, R.color.muted)

    init {
        vm.status.observe(act) { status.text = it?.get(act).orEmpty() }
        vm.added.observe(act) { e -> e.take()?.let { done(it) } }
        column.addView(View(act), LinearLayout.LayoutParams(-1, 0, 1f))
        column.addView(title, LinearLayout.LayoutParams(act.dp(210), -2).apply { bottomMargin = act.dp(32) })

        // Server, with the advanced connection as a pictogram in the field.
        val box = LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(act.dp(20), act.dp(20), act.dp(20), act.dp(16))
            background = act.shape(act.col(R.color.panel), 22, act.col(R.color.line))
            elevation = act.dp(6).toFloat()
        }
        // "Advanced", small, at the top right of the box, on the line of the server.
        box.addView(LinearLayout(act).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            addView(label(act.s(R.string.login_server)), LinearLayout.LayoutParams(0, -2, 1f))
            addView(advancedLink.apply {
                minHeight = act.dp(48); minWidth = act.dp(48); gravity = Gravity.CENTER_VERTICAL or Gravity.END
                setPadding(act.dp(10), 0, act.dp(4), 0)
                setOnClickListener { advanced(advancedBody.visibility != View.VISIBLE) }
            })
        })
        box.addView(server)
        box.addView(label(act.s(R.string.login_account)))
        box.addView(account)
        box.addView(label(act.s(R.string.login_passphrase)))
        box.addView(inField(passphrase, R.drawable.ic_eye) { toggle ->
            val visible = passphrase.transformationMethod == null
            passphrase.transformationMethod = if (visible) PasswordTransformationMethod.getInstance() else null
            passphrase.setSelection(passphrase.text.length)
            toggle.parent?.let { (it as View).contentDescription = act.s(if (visible) R.string.login_show_passphrase else R.string.login_hide_passphrase) }
            toggle.setImageResource(if (visible) R.drawable.ic_eye else R.drawable.ic_eye_off)
        })
        // Log in, and the QR code as a button of its own beside it.
        val qr = FrameLayout(act).apply {
            background = act.pressable(act.col(R.color.panel), 20, act.col(R.color.line))
            isClickable = true
            contentDescription = act.s(R.string.login_scan_description)
            setOnClickListener { scan() }
            addView(act.icon(R.drawable.ic_qr, R.color.text, 24).apply { importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO; layoutParams = FrameLayout.LayoutParams(act.dp(24), act.dp(24), Gravity.CENTER) })
        }
        box.addView(LinearLayout(act).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(act.pill(act.s(R.string.login_button), true) { submit() }.apply { gravity = Gravity.CENTER }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(qr, LinearLayout.LayoutParams(act.dp(56), -1).apply { leftMargin = act.dp(10) })
        }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = act.dp(22) })
        box.addView(status, LinearLayout.LayoutParams(-1, -2).apply { topMargin = act.dp(10) })

        // Advanced connection: closed until asked for.
        advancedBody.addView(act.muted(act.s(R.string.login_advanced_address_note), 13f))
        advancedBody.addView(label(act.s(R.string.login_node_address)))
        advancedBody.addView(peer)
        advancedBody.addView(act.muted(act.s(R.string.login_code_note), 13f).apply { setPadding(0, act.dp(16), 0, 0) })
        advancedBody.addView(label(act.s(R.string.login_code_label)))
        advancedBody.addView(code)
        advancedBody.addView(act.pill(act.s(R.string.login_use_code), true) { submitCode() }.apply { gravity = Gravity.CENTER },
            LinearLayout.LayoutParams(-1, -2).apply { topMargin = act.dp(12) })
        box.addView(advancedBody)
        column.addView(box, LinearLayout.LayoutParams(-1, -2).apply { gravity = Gravity.CENTER_HORIZONTAL })
        column.addView(back, LinearLayout.LayoutParams(-1, -2))
        column.addView(View(act), LinearLayout.LayoutParams(-1, 0, 1.4f))
    }

    /** With the keyboard up there is little room: the title and the advanced part make way. */
    fun keyboard(up: Boolean) {
        val gone = if (up) View.GONE else View.VISIBLE
        title.visibility = gone
        if (up) {
            // Not while typing in it, and no `fullScroll`: it moves the focus to the last field.
            if (advancedBody.findFocus() == null) advanced(false)
            scroll.post { scroll.smoothScrollTo(0, column.height) }
        }
    }

    /** The status bar's height, when the page is drawn behind it. */
    fun insetTop(px: Int) = column.setPadding(act.dp(20), act.dp(24) + px, act.dp(20), act.dp(24))

    private fun label(s: String): TextView =
        act.muted(s, 12f).apply { setPadding(act.dp(4), act.dp(12), 0, act.dp(4)) }

    /** A field with a pictogram button at its end. */
    private fun inField(field: View, icon: Int, onTap: (ImageView) -> Unit): FrameLayout {
        val button = act.icon(icon, R.color.muted, 22)
        return FrameLayout(act).apply {
            addView(field, FrameLayout.LayoutParams(-1, -2))
            addView(FrameLayout(act).apply {
                addView(button.apply { layoutParams = FrameLayout.LayoutParams(act.dp(22), act.dp(22), Gravity.CENTER) })
                background = act.pressable(0, 24)
                isClickable = true
                contentDescription = act.s(R.string.login_show_passphrase)
                setOnClickListener { onTap(button) }
            }, FrameLayout.LayoutParams(act.dp(48), act.dp(48), Gravity.END or Gravity.CENTER_VERTICAL).apply { rightMargin = act.dp(4) })
        }
    }

    private fun advanced(open: Boolean) {
        advancedBody.visibility = if (open) View.VISIBLE else View.GONE
        advancedLink.setTextColor(act.col(if (open) R.color.accent else R.color.muted))
    }

    /** Opens the page: `required` when the phone has no account (nothing to go back to). */
    fun open(required: Boolean) {
        this.required = required
        back.visibility = if (required) View.GONE else View.VISIBLE
        server.setText(""); account.setText(""); passphrase.setText(""); peer.setText(""); code.setText("")
        vm.say(null)
        advanced(false)
        scroll.scrollTo(0, 0)
    }

    override fun onBack(): Boolean {
        if (!required) { act.closeLogin(); return true }
        return true // nothing behind this page: back does not leave the app from here
    }

    private fun scan() {
        val intent = IntentIntegrator(act).setPrompt(act.s(R.string.login_scan_prompt))
            .setBeepEnabled(false).setOrientationLocked(false)
            .setDesiredBarcodeFormats(IntentIntegrator.QR_CODE).createScanIntent()
        act.launch(intent) { scanned(it.resultCode, it.data) }
    }

    private fun scanned(result: Int, data: Intent?) {
        val text = IntentIntegrator.parseActivityResult(result, data)?.contents ?: return
        val t = text.trim()
        when {
            isCode(t) -> { this.code.setText(t); submitCode() }
            // An address (the node's, or its web page's): the account and passphrase are still to give.
            else -> { server.setText(t); vm.say(R.string.login_address_read) }
        }
    }

    /** Server (or node address), account and passphrase. */
    private fun submit() {
        if (vm.busy.value == true) return
        val s = peer.text.toString().trim().ifEmpty { server.text.toString().trim() }
        // A code pasted in the server field is a code all the same.
        if (isCode(s)) { code.setText(s); submitCode(); return }
        vm.logIn(s, account.text.toString().trim(), passphrase.text.toString())
    }

    /** A pairing code or an invitation (its token, or the link of the web page). */
    private fun isCode(t: String) = t.startsWith("amana-pair:") || invitationToken(t) != null

    /** A pairing code, or an invitation to create the account. */
    private fun submitCode() {
        if (vm.busy.value == true) return
        val t = code.text.toString().trim()
        val invitation = invitationToken(t)
        when {
            invitation != null -> act.askNewPassphrase(act.s(R.string.login_create_title), act.s(R.string.login_create_action)) { p -> vm.enroll(invitation, p) }
            t.startsWith("amana-pair:") -> vm.pair(t)
            else -> vm.say(R.string.login_not_a_code)
        }
    }

    private fun done(added: Added) {
        val finish = { act.closeLogin(true); act.toast(act.s(R.string.login_logged_in, added.account.name)) }
        val phrase = added.recoveryPhrase
        if (phrase == null) finish()
        else act.showSecretOnce(act.s(R.string.recovery_title), act.s(R.string.recovery_message), phrase) { finish() }
    }
}
