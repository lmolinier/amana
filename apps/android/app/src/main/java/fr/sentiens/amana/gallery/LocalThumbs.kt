package fr.sentiens.amana.gallery

import fr.sentiens.amana.ui.*
import android.util.Size
import android.provider.MediaStore
import android.os.Build
import android.content.ContentUris
import android.content.Context
import android.graphics.Bitmap
import android.widget.ImageView
import java.util.concurrent.Executors

/**
 * The thumbnail the phone itself has of a picture it just backed up. The node makes its own later
 * (it has thousands to make after a first backup); this one is there at once. Found by name and
 * size in the gallery; `otherwise` runs, on the main thread, when the phone has no such picture.
 */
object LocalThumbs {
    private val pool = Executors.newFixedThreadPool(2)

    fun load(ctx: Context, name: String, size: Long, into: ImageView, otherwise: () -> Unit) {
        val key = "phone/$name/$size"
        into.tag = key
        val app = ctx.applicationContext
        pool.execute {
            val bitmap = runCatching { find(app, name, size) }.getOrNull()
            into.post {
                if (into.tag != key) return@post
                if (bitmap != null) into.setImageBitmap(bitmap) else otherwise()
            }
        }
    }

    private fun find(ctx: Context, name: String, size: Long): Bitmap? {
        for (base in listOf(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, MediaStore.Video.Media.EXTERNAL_CONTENT_URI)) {
            val id = ctx.contentResolver.query(
                base, arrayOf(MediaStore.MediaColumns._ID),
                "${MediaStore.MediaColumns.DISPLAY_NAME} = ? AND ${MediaStore.MediaColumns.SIZE} = ?",
                arrayOf(name, size.toString()), null,
            )?.use { if (it.moveToFirst()) it.getLong(0) else null } ?: continue
            val uri = ContentUris.withAppendedId(base, id)
            return if (Build.VERSION.SDK_INT >= 29) ctx.contentResolver.loadThumbnail(uri, Size(256, 256), null)
            else if (base == MediaStore.Images.Media.EXTERNAL_CONTENT_URI)
                @Suppress("DEPRECATION") MediaStore.Images.Thumbnails.getThumbnail(ctx.contentResolver, id, MediaStore.Images.Thumbnails.MINI_KIND, null)
            else null
        }
        return null
    }
}
