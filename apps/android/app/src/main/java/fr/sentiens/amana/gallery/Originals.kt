package fr.sentiens.amana.gallery

import fr.sentiens.amana.core.*
import fr.sentiens.amana.files.*
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import java.io.File

/** The original files of the pictures looked at in full, and the picture decoded from one. */
object Originals {
    /**
     * The original file of a picture: the copy on this phone when there is one (a backed-up
     * picture is usually still there: nothing to download), else the one in the cache, downloaded
     * if it is not there yet. The cache is kept within the size the user chose.
     */
    fun file(ctx: Context, c: uniffi.amana_ffi.AmanaClient, space: String, photo: Photo): File {
        val account = Accounts.activeId(ctx)
        LocalCopies.find(ctx, account, photo)?.let { return it }
        val file = File(ctx.cacheDir, "orig/$account/${photo.stem}")
        if (file.exists()) { file.setLastModified(System.currentTimeMillis()); return file }
        file.parentFile?.mkdirs()
        val part = File.createTempFile(".${photo.stem}", ".part", file.parentFile)
        try { c.download(space, photo.path, part.path); if (!part.renameTo(file)) part.delete() } finally { part.delete() }
        CacheSettings.trim(ctx, CacheSettings.Kind.ORIGINALS)
        return file
    }

    /** A picture at screen size, from the original, turned the way the camera meant. */
    fun bitmap(ctx: Context, c: uniffi.amana_ffi.AmanaClient, space: String, photo: Photo, max: Int = 2048): Bitmap? {
        val file = file(ctx, c, space, photo)
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        var sample = 1
        while (bounds.outWidth / sample > max * 2 || bounds.outHeight / sample > max * 2) sample *= 2
        val bitmap = BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample }) ?: return null
        val turn = when (runCatching { ExifInterface(file.path).getAttributeInt(ExifInterface.TAG_ORIENTATION, 1) }.getOrDefault(1)) {
            3 -> 180f; 6 -> 90f; 8 -> 270f; else -> 0f
        }
        return if (turn == 0f) bitmap else Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, Matrix().apply { postRotate(turn) }, true)
    }
}
