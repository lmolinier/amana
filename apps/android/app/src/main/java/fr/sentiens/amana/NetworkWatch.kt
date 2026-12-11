package fr.sentiens.amana

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import java.lang.ref.WeakReference
import java.util.concurrent.Executors
import uniffi.amana_ffi.AmanaClient

/**
 * Tells the connections to the node when the phone changes network (Wi-Fi to mobile data, or the
 * reverse). The native code cannot watch for it on Android; without it, a connection made over the
 * network that is gone is kept until it times out, and the addresses it learnt are the old ones, so
 * the node stays out of reach for a long time.
 */
object NetworkWatch {
    private val clients = ArrayList<WeakReference<AmanaClient>>()
    private val worker = Executors.newSingleThreadExecutor()
    private var registered = false
    private var current: Network? = null

    /** A connection to follow; the ones that are gone are forgotten. */
    fun track(c: Context, client: AmanaClient) {
        synchronized(clients) {
            clients.removeAll { it.get() == null }
            clients += WeakReference(client)
        }
        register(c.applicationContext)
    }

    @Synchronized
    private fun register(c: Context) {
        if (registered) return
        val cm = c.getSystemService(ConnectivityManager::class.java) ?: return
        registered = true
        cm.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                // The first call only says which network there is now.
                val before = current
                current = network
                if (before != null && before != network) changed(c)
            }

            override fun onLost(network: Network) {
                if (current == network) current = null
            }
        })
    }

    private fun changed(c: Context) {
        val live = synchronized(clients) { clients.mapNotNull { it.get() } }
        worker.execute {
            live.forEach { runCatching { it.networkChanged() } }
            android.os.Handler(android.os.Looper.getMainLooper()).post { NodeLink.check() }
        }
    }
}
