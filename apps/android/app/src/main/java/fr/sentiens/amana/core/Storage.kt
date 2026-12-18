package fr.sentiens.amana.core

import fr.sentiens.amana.ui.*
import android.content.Context
import java.io.File

/** The app's SharedPreferences files: one way to open them (the application's context, private). */
object Prefs {
    fun of(ctx: Context, name: String): android.content.SharedPreferences =
        ctx.applicationContext.getSharedPreferences(name, Context.MODE_PRIVATE)
}

/**
 * Writes the file whole or not at all: the bytes go to a temporary file beside it, which takes its
 * place. The reader of a file that a crash interrupted finds the old one, never half of the new.
 * A failure to put it in place is an error: nothing is silently left unwritten.
 */
fun File.writeAtomic(bytes: ByteArray) {
    parentFile?.mkdirs()
    val temp = File(path + ".tmp")
    try {
        temp.writeBytes(bytes)
        java.nio.file.Files.move(temp.toPath(), toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING, java.nio.file.StandardCopyOption.ATOMIC_MOVE)
    } finally { temp.delete() }
}

fun File.writeAtomic(text: String) = writeAtomic(text.toByteArray())

/** What a cache folder holds. */
object Disk {
    private val trimLock = Any()

    fun size(dir: File): Long = dir.walkTopDown().filter { it.isFile }.sumOf { it.length() }

    /** Keeps what is under `dirs` (caches) within `max` bytes together: the least recently used go first. */
    fun trim(dirs: List<File>, max: Long) = synchronized(trimLock) {
        // Each file's date is read once: files used meanwhile change theirs, and a sort whose keys
        // move under it fails. A file being written (`.part`, `.tmp`) is not counted nor removed.
        val files = dirs.flatMap { it.walkTopDown().filter { f -> f.isFile && !f.name.endsWith(".part") && !f.name.endsWith(".tmp") }.toList() }
            .map { it to it.lastModified() }
            .sortedByDescending { it.second }
        var total = 0L
        files.forEach { (f, _) -> total += f.length(); if (total > max) f.delete() }
    }
}
