package fr.sentiens.amana.gallery

import fr.sentiens.amana.ui.*
import java.io.File
import java.io.RandomAccessFile

/**
 * A "motion photo" (Pixel, and the phones that follow Google's format) is a JPEG with a short MP4
 * video stuck on its end: the file is kept whole by the backup, and this finds the video in it.
 *
 * The XMP at the start of the file says it: the item `video/mp4` of its container has a `Length`
 * (the older form says `MicroVideoOffset`), counted from the end of the file.
 */
object MotionPhoto {
    private const val HEAD = 256 * 1024

    /** Where the video starts in `file` (a JPEG), or -1 if it is not a motion photo. */
    fun videoStart(file: File): Long = try {
        val size = file.length()
        RandomAccessFile(file, "r").use { f ->
            val head = ByteArray(minOf(size, HEAD.toLong()).toInt())
            f.readFully(head)
            if (head.size < 4 || head[0] != 0xFF.toByte() || head[1] != 0xD8.toByte()) return -1
            val xmp = String(head, Charsets.ISO_8859_1)
            if (!xmp.contains("MotionPhoto") && !xmp.contains("MicroVideo")) return -1
            var length = Regex("<Container:Item\\b[^>]*>").findAll(xmp)
                .map { it.value }.filter { it.contains("video/mp4") }
                .mapNotNull { Regex("Item:Length=\"(\\d+)\"").find(it)?.groupValues?.get(1)?.toLongOrNull() }
                .firstOrNull() ?: -1L
            if (length <= 0) length = Regex("MicroVideoOffset=\"(\\d+)\"").find(xmp)?.groupValues?.get(1)?.toLongOrNull() ?: -1L
            if (length <= 16 || length >= size) return -1
            val start = size - length
            // What is there must be the start of an MP4 file: a box that says `ftyp`.
            val box = ByteArray(8)
            f.seek(start); f.readFully(box)
            if (String(box, 4, 4, Charsets.ISO_8859_1) == "ftyp") start else -1
        }
    } catch (_: Exception) { -1 }

    /**
     * The video of the motion photo `file`, as a file of its own in the cache: the picture may be
     * a file of the phone's gallery, where nothing of ours belongs.
     */
    fun extract(ctx: android.content.Context, file: File, start: Long): File {
        val key = "%08x".format(file.path.hashCode()) + "-${file.length()}-${file.lastModified()}"
        val out = File(ctx.cacheDir, "orig/motion/$key.mp4")
        if (out.exists() && out.length() == file.length() - start) { out.setLastModified(System.currentTimeMillis()); return out }
        out.parentFile?.mkdirs()
        val part = File(out.path + ".part")
        RandomAccessFile(file, "r").use { f ->
            f.seek(start)
            part.outputStream().use { o ->
                val buffer = ByteArray(64 * 1024)
                while (true) { val n = f.read(buffer); if (n < 0) break; o.write(buffer, 0, n) }
            }
        }
        if (!part.renameTo(out)) { part.delete(); throw java.io.IOException("cache") }
        return out
    }
}
