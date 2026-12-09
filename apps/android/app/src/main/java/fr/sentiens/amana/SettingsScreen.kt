package fr.sentiens.amana

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.provider.DocumentsContract
import android.view.View
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.concurrent.thread

/**
 * The account in use (switch to another, log out), and the rest: this phone's key, the system
 * file picker. Logging in is the login page's job ([LoginScreen]). The photo backup has its own tab.
 */
class SettingsScreen(act: MainActivity) : Screen(act) {
    private val ctx = act
    private val accountsBox = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
    private val key = ctx.text("", 12f, R.color.muted).apply { setTextIsSelectable(true); typeface = android.graphics.Typeface.MONOSPACE }
    private val copy: TextView
    private val jobs = JobsCard(act)
    private val column = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ctx.dp(16), ctx.dp(18), ctx.dp(16), ctx.dp(32)) }
    override val root: View = ScrollView(ctx).apply { addView(column) }

    private fun gap() = LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(12) }
    private fun title(s: String) = ctx.text(s, 17f, display = true).apply { setPadding(0, 0, 0, ctx.dp(6)) }
    private fun note(s: String) = ctx.muted(s, 13f).apply { setPadding(0, 0, 0, ctx.dp(8)) }

    init {
        column.addView(ctx.heading(ctx.s(R.string.settings_title)).apply { setPadding(ctx.dp(4), 0, 0, ctx.dp(4)) })

        // --- Accounts ---
        column.addView(ctx.card(
            title(ctx.s(R.string.settings_accounts)),
            note(ctx.s(R.string.settings_accounts_note)),
            accountsBox,
            LinearLayout(ctx).apply { setPadding(0, ctx.dp(12), 0, 0); addView(ctx.pill(ctx.s(R.string.account_add)) { ctx.showLogin(false) }) },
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

        // --- Background work of the node ---
        column.addView(jobs.root, gap())

        // --- Advanced ---
        copy = ctx.pill(ctx.s(R.string.settings_key_copy)) {
            (ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("amana key", key.text))
            ctx.toast(ctx.s(R.string.settings_key_copied))
        }
        column.addView(ctx.card(
            title(ctx.s(R.string.settings_advanced)),
            note(ctx.s(R.string.settings_key_note)),
            key,
            LinearLayout(ctx).apply {
                setPadding(0, ctx.dp(12), 0, 0)
                addView(copy)
                addView(ctx.pill(ctx.s(R.string.settings_unlock)) { unlock() }, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = ctx.dp(8) })
            },
        ), gap())
    }

    private fun draw() {
        val active = Accounts.active(ctx) ?: return
        accountsBox.removeAllViews()
        Accounts.list(ctx).forEach { a ->
            accountsBox.addView(LinearLayout(ctx).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = android.view.Gravity.CENTER_VERTICAL
                background = ctx.shape(ctx.col(R.color.bg), 12, ctx.col(if (a.id == active.id) R.color.accent else R.color.line))
                setPadding(ctx.dp(12), ctx.dp(10), ctx.dp(12), ctx.dp(10))
                addView(ctx.avatar(a.name, 34))
                addView(LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(ctx.text(a.name, 15f))
                    addView(ctx.muted(
                        ctx.s(if (PhotoSettings(ctx, a.id).enabled) R.string.settings_backup_on else R.string.settings_backup_off).let {
                        if (a.id == active.id) ctx.s(R.string.settings_account_in_use, it) else it.replaceFirstChar { c -> c.uppercase() }
                    },
                        12f,
                    ))
                }, LinearLayout.LayoutParams(0, -2, 1f).apply { leftMargin = ctx.dp(12) })
                addView(ctx.text(ctx.s(R.string.settings_log_out), 13f, R.color.accent).apply {
                    setPadding(ctx.dp(10), ctx.dp(8), ctx.dp(4), ctx.dp(8))
                    setOnClickListener { ctx.logout(a) }
                })
                if (a.id != active.id) setOnClickListener { Accounts.setActive(ctx, a.id); ctx.accountChanged() }
            }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ctx.dp(6) })
        }
        key.text = ""
        thread {
            val k = runCatching { Config.deviceKey(ctx, active) }
            ctx.runOnUiThread {
                key.text = k.getOrElse { it.message ?: "error" }
                copy.isEnabled = k.isSuccess
            }
        }
    }

    private fun unlock() {
        val a = Accounts.active(ctx) ?: return
        ctx.askPassphrase(ctx.s(R.string.settings_unlock_title, a.name), ctx.s(R.string.settings_unlock_message), ctx.s(R.string.settings_unlock_action)) { pass ->
            ctx.toast(ctx.s(R.string.settings_unlocking))
            thread {
                val r = runCatching { Config.unlock(ctx, a, pass) }
                ctx.runOnUiThread { ctx.toast(r.fold({ ctx.s(R.string.settings_unlocked) }, { ctx.s(R.string.settings_unlock_failed, Node.message(it)) })) }
            }
        }
    }

    override fun onShow() { draw(); jobs.start() }

    override fun onHide() = jobs.stop()
}
