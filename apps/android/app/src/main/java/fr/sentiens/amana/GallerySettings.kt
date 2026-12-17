package fr.sentiens.amana

import android.content.Context
import org.json.JSONObject

/**
 * Which spaces have a gallery on this phone, and which folders of a space it shows. Every space has
 * one, with all its folders, until it is changed here. Kept per account, on the phone only.
 */
object GallerySettings {
    /** Raised at each change: the gallery on screen reads its pictures again when it is not the one it showed. */
    @Volatile var version = 0
        private set

    private fun prefs(ctx: Context) = ctx.getSharedPreferences("gallery", Context.MODE_PRIVATE)

    private fun read(ctx: Context, account: String) = runCatching { JSONObject(prefs(ctx).getString(account, null) ?: "{}") }.getOrDefault(JSONObject())

    private fun change(ctx: Context, account: String, space: String, edit: (JSONObject) -> Unit) {
        val all = read(ctx, account)
        val one = all.optJSONObject(space) ?: JSONObject()
        edit(one)
        if (one.length() == 0) all.remove(space) else all.put(space, one)
        prefs(ctx).edit().putString(account, all.toString()).apply()
        version++
    }

    /** Does the space have a gallery? */
    fun isOn(ctx: Context, account: String, space: String): Boolean = !(read(ctx, account).optJSONObject(space)?.optBoolean("off", false) ?: false)

    fun setOn(ctx: Context, account: String, space: String, on: Boolean) = change(ctx, account, space) { if (on) it.remove("off") else it.put("off", true) }

    /** The folders of the space that the gallery shows (with what is inside them); none means all of it. */
    fun folders(ctx: Context, account: String, space: String): Set<String> {
        val a = read(ctx, account).optJSONObject(space)?.optJSONArray("folders") ?: return emptySet()
        return (0 until a.length()).map { a.getString(it) }.toSet()
    }

    fun setFolders(ctx: Context, account: String, space: String, folders: Set<String>) = change(ctx, account, space) {
        if (folders.isEmpty()) it.remove("folders") else it.put("folders", org.json.JSONArray(folders.sorted()))
    }

    /** The spaces that have a gallery, in the node's order. */
    fun on(ctx: Context, account: String, spaces: List<String>) = spaces.filter { isOn(ctx, account, it) }

    /** The pictures of the folders the gallery of the space shows. */
    fun shown(ctx: Context, account: String, space: String, photos: List<Photo>): List<Photo> {
        val folders = folders(ctx, account, space)
        return if (folders.isEmpty()) photos else photos.filter { p -> folders.any { p.path.startsWith("$it/") } }
    }

    /** Every folder that holds a picture or a video, and the folders above it: what can be picked. */
    fun foldersOf(photos: List<Photo>): List<String> {
        val all = sortedSetOf<String>()
        for (p in photos) {
            var dir = p.path.substringBeforeLast('/', "")
            while (dir.isNotEmpty()) { all.add(dir); dir = dir.substringBeforeLast('/', "") }
        }
        return all.toList()
    }
}
