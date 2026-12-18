package fr.sentiens.amana

import android.content.Context
import org.json.JSONObject

/**
 * Which spaces have a gallery on this phone, and which folders of a space it shows. Every space has
 * one, with all its folders, until it is changed here. Kept per account, on the phone only.
 */
object GallerySettings {
    /** Raised at each change: the gallery on screen reads its pictures again when it is not the one it showed. */
    val version: Int get() = changes.get()
    private val changes = java.util.concurrent.atomic.AtomicInteger()

    private fun prefs(ctx: Context) = ctx.getSharedPreferences("gallery", Context.MODE_PRIVATE)

    private fun read(ctx: Context, account: String) = runCatching { JSONObject(prefs(ctx).getString(account, null) ?: "{}") }.getOrDefault(JSONObject())

    private fun change(ctx: Context, account: String, space: String, edit: (JSONObject) -> Unit) {
        val all = read(ctx, account)
        val one = all.optJSONObject(space) ?: JSONObject()
        edit(one)
        if (one.length() == 0) all.remove(space) else all.put(space, one)
        prefs(ctx).edit().putString(account, all.toString()).apply()
        changes.incrementAndGet()
    }

    /** Does the space have a gallery? */
    fun isOn(ctx: Context, account: String, space: String): Boolean = !(read(ctx, account).optJSONObject(space)?.optBoolean("off", false) ?: false)

    fun setOn(ctx: Context, account: String, space: String, on: Boolean) = change(ctx, account, space) { if (on) it.remove("off") else it.put("off", true) }

    /** The folders of the space that the gallery shows (only the pictures that are in them, not in their subfolders); none means all of them. */
    fun folders(ctx: Context, account: String, space: String): Set<String> {
        val a = read(ctx, account).optJSONObject(space)?.optJSONArray("folders") ?: return emptySet()
        return (0 until a.length()).map { a.getString(it) }.toSet()
    }

    fun setFolders(ctx: Context, account: String, space: String, folders: Set<String>) = change(ctx, account, space) {
        if (folders.isEmpty()) it.remove("folders") else it.put("folders", org.json.JSONArray(folders.sorted()))
    }

    /** The spaces that have a gallery, in the node's order. */
    fun on(ctx: Context, account: String, spaces: List<String>) = spaces.filter { isOn(ctx, account, it) }

    /** The folder a picture is in (empty: the top of the space). */
    fun dirOf(p: Photo) = p.path.substringBeforeLast('/', "")

    /** The pictures of the folders the gallery of the space shows. */
    fun shown(ctx: Context, account: String, space: String, photos: List<Photo>): List<Photo> {
        val folders = folders(ctx, account, space)
        return if (folders.isEmpty()) photos else photos.filter { dirOf(it) in folders }
    }

    /** The folders that hold a picture or a video, with what they hold: what can be picked. */
    fun foldersOf(photos: List<Photo>): List<Pair<String, List<Photo>>> =
        photos.groupBy { dirOf(it) }.toSortedMap().map { (dir, list) -> dir to list }

    /** How many pictures a row of the grid holds (pinch to change): the same for every account, as it is about the phone's screen. */
    fun columns(ctx: Context): Int = ctx.applicationContext.getSharedPreferences("gallery-ui", Context.MODE_PRIVATE).getInt("columns", DEFAULT_COLUMNS)

    fun setColumns(ctx: Context, n: Int) = ctx.applicationContext.getSharedPreferences("gallery-ui", Context.MODE_PRIVATE).edit().putInt("columns", n).apply()

    private const val DEFAULT_COLUMNS = 4
}
