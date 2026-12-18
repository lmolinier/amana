package fr.sentiens.amana.gallery

import fr.sentiens.amana.core.*
import fr.sentiens.amana.files.*
import fr.sentiens.amana.ui.*
import android.content.Context
import java.io.File

/**
 * How much of the phone the app may keep to avoid downloading again, and whether it prefers the
 * copy of a picture that is already on this phone ([LocalCopies]). One set for the app, not per
 * account: it is the phone's storage that is shared.
 */
object CacheSettings {
    private const val MB = 1024L * 1024

    /** The caches, each in its own folders of the app's cache directory. */
    enum class Kind(val key: String, val dirs: List<String>, val choices: List<Long>, val default: Long) {
        /** The original files of the pictures looked at in full. */
        ORIGINALS("originals", listOf("orig"), listOf(100, 500, 1000, 2000, 5000, 10000), 500),
        /** The thumbnails of the grid. */
        THUMBNAILS("thumbnails", listOf("thumbs", "micro"), listOf(200, 600, 1000, 2000), 600),
        /** The files of the file browser opened for a preview. */
        PREVIEWS("previews", listOf("preview"), listOf(100, 300, 1000), 300),
        /** The tiles of the maps. */
        MAPS("maps", listOf("osm"), listOf(50, 120, 500), 120),
    }

    private fun prefs(ctx: Context) = Prefs.of(ctx, "cache")

    /** Whether a picture that is on this phone is shown from there rather than downloaded. */
    fun useLocal(ctx: Context): Boolean = prefs(ctx).getBoolean("useLocal", true)
    fun setUseLocal(ctx: Context, on: Boolean) = prefs(ctx).edit().putBoolean("useLocal", on).apply()

    /** What `kind` may take, in bytes. */
    fun limit(ctx: Context, kind: Kind): Long = prefs(ctx).getLong("limit.${kind.key}", kind.default) * MB
    fun setLimit(ctx: Context, kind: Kind, megabytes: Long) {
        prefs(ctx).edit().putLong("limit.${kind.key}", megabytes).apply()
        // A smaller limit is applied now, not at the next download.
        Thumbs.trimNow(ctx, kind)
    }

    /** What `kind` takes now, in bytes. */
    fun used(ctx: Context, kind: Kind): Long = kind.dirs.sumOf { Disk.size(File(ctx.cacheDir, it)) }

    /** Keeps `kind` within its limit: the least recently used files go first, across all its folders. */
    fun trim(ctx: Context, kind: Kind) = Disk.trim(kind.dirs.map { File(ctx.cacheDir, it) }, limit(ctx, kind))

    fun clear(ctx: Context, kind: Kind) {
        kind.dirs.forEach { File(ctx.cacheDir, it).deleteRecursively() }
        if (kind == Kind.THUMBNAILS) Thumbs.forgetCaches()
    }

    fun label(megabytes: Long): String = if (megabytes >= 1000) "${megabytes / 1000} GB" else "$megabytes MB"
}
