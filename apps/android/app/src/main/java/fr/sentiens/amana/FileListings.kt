package fr.sentiens.amana

import android.content.Context
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import uniffi.amana_ffi.EntryInfo

/**
 * The last listing of each folder the file browser showed, and the names of the spaces, kept on
 * the phone: the browser opens on them at once and asks the node what changed meanwhile. The node
 * may take seconds to answer (its disk, the network), and an empty screen with a wheel is a poor
 * way to wait for a list that was there a minute ago.
 * Kept with the gallery's files of the account, which go when the account does.
 */
object FileListings {
    private fun dir(ctx: Context, account: String) = File(ctx.filesDir, "gallery/$account/files")
    private fun file(ctx: Context, account: String, space: String, path: String) =
        File(dir(ctx, account), "%08x.json".format("$space/$path".hashCode()))

    fun read(ctx: Context, account: String, space: String, path: String): List<EntryInfo>? = runCatching {
        val o = JSONObject(file(ctx, account, space, path).readText())
        if (o.getString("space") != space || o.getString("path") != path) return null // another folder with the same short name
        val rows = o.getJSONArray("entries")
        (0 until rows.length()).map { val r = rows.getJSONArray(it); EntryInfo(r.getString(0), r.getBoolean(1), r.getLong(2).toULong(), r.getLong(3).toULong()) }
    }.getOrNull()

    fun write(ctx: Context, account: String, space: String, path: String, entries: List<EntryInfo>) {
        runCatching {
            val rows = JSONArray()
            entries.forEach { rows.put(JSONArray().put(it.name).put(it.isDir).put(it.size.toLong()).put(it.modified.toLong())) }
            put(file(ctx, account, space, path), JSONObject().put("space", space).put("path", path).put("entries", rows))
        }
    }

    /** The names of the spaces, and the one the browser showed last. */
    fun readSpaces(ctx: Context, account: String): Pair<List<String>, String?>? = runCatching {
        val o = JSONObject(File(dir(ctx, account), "spaces.json").readText())
        val names = o.getJSONArray("spaces").let { a -> (0 until a.length()).map { a.getString(it) } }
        names to o.optString("last").takeIf { it.isNotEmpty() }
    }.getOrNull()

    fun writeSpaces(ctx: Context, account: String, spaces: List<String>, last: String?) {
        runCatching { put(File(dir(ctx, account), "spaces.json"), JSONObject().put("spaces", JSONArray(spaces)).put("last", last ?: "")) }
    }

    private fun put(f: File, o: JSONObject) {
        f.parentFile?.mkdirs()
        val tmp = File(f.path + ".tmp"); tmp.writeText(o.toString()); tmp.renameTo(f)
    }
}
