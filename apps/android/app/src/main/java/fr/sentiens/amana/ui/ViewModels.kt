package fr.sentiens.amana.ui

import fr.sentiens.amana.core.*
import fr.sentiens.amana.*
import android.app.Application
import androidx.annotation.StringRes
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.LiveData
import androidx.lifecycle.MutableLiveData
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import java.util.concurrent.Executors
import uniffi.amana_ffi.AmanaException

/**
 * Where the app is, kept across what recreates the activity (a switch to dark mode, the system
 * reclaiming the process): the tab, and whether the login page is open.
 */
class MainViewModel(private val state: SavedStateHandle) : ViewModel() {
    var tab: Int
        get() = state["tab"] ?: 0
        set(v) { state["tab"] = v }
    var loggingIn: Boolean
        get() = state["loggingIn"] ?: false
        set(v) { state["loggingIn"] = v }
    /** The login page has nothing behind it (no account yet): it has no Cancel. */
    var loginRequired: Boolean
        get() = state["loginRequired"] ?: true
        set(v) { state["loginRequired"] = v }
}

/**
 * Logging in, off the screen: the call to the node goes on when the activity is recreated, and its
 * answer waits for the new one. The page reads [status], [busy] and [added] and draws them.
 */
class LoginViewModel(app: Application) : AndroidViewModel(app) {
    private val worker = Executors.newSingleThreadExecutor()

    private val _status = MutableLiveData<UiText?>(null)
    /** What the page says under the box. */
    val status: LiveData<UiText?> = _status
    private val _busy = MutableLiveData(false)
    val busy: LiveData<Boolean> = _busy
    private val _added = MutableLiveData<Event<Added>>()
    /** The account that was added, once. */
    val added: LiveData<Event<Added>> = _added

    fun say(text: UiText?) = _status.postValue(text)
    fun say(@StringRes res: Int) = say(UiText.of(res))

    /** Server (or node address), account and passphrase. */
    fun logIn(server: String, account: String, passphrase: String) {
        when {
            server.isEmpty() -> say(R.string.login_need_server)
            account.isEmpty() || passphrase.isEmpty() -> say(R.string.login_need_credentials)
            else -> attempt(R.string.login_busy_login, false) { Config.addWithLogin(getApplication(), Config.resolveServer(server), account, passphrase) }
        }
    }

    /** A pairing code (`amana-pair:…`). */
    fun pair(code: String) = attempt(R.string.login_busy_connect, true) { Config.addWithCode(getApplication(), code) }

    /** An invitation, with the passphrase chosen for the new account. */
    fun enroll(invitation: String, passphrase: String) =
        attempt(R.string.login_busy_create, true) { Config.addWithInvitation(getApplication(), invitation, passphrase) }

    private fun attempt(@StringRes busyText: Int, byCode: Boolean, work: () -> Added) {
        if (_busy.value == true) return
        _busy.value = true
        say(busyText)
        worker.execute {
            val r = runCatching(work)
            _busy.postValue(false)
            r.onSuccess { say(null); _added.postValue(Event(it)) }.onFailure {
                say(when (it) {
                    is AmanaException.NotAuthorized -> UiText.of(if (byCode) R.string.login_refused_code else R.string.login_refused_credentials)
                    else -> UiText.of(R.string.login_failed, it.asText())
                })
            }
        }
    }

    override fun onCleared() = worker.shutdown()
}
