package fr.sentiens.amana

import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.CancellationSignal
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import android.webkit.MimeTypeMap
import android.widget.Toast
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import uniffi.amana_ffi.AmanaClient
import uniffi.amana_ffi.AmanaException

/**
 * The node in the system file picker and the Files app.
 *
 * Document ids: `~` is the root (the list of spaces); `<space>/<path>` is anything else, the
 * root of a space being `<space>/`. Files are downloaded to the cache when opened and uploaded
 * when a writer closes them.
 */
class AmanaDocumentsProvider : DocumentsProvider() {
    companion object {
        const val AUTHORITY = "fr.sentiens.amana.documents"
        const val ROOT_ID = "amana"
        private const val ROOT_DOC = "~"
        private const val MOVABLE = Document.FLAG_SUPPORTS_DELETE or Document.FLAG_SUPPORTS_RENAME or
            Document.FLAG_SUPPORTS_MOVE
        private val ROOT_COLUMNS = arrayOf(
            Root.COLUMN_ROOT_ID, Root.COLUMN_FLAGS, Root.COLUMN_ICON, Root.COLUMN_TITLE,
            Root.COLUMN_SUMMARY, Root.COLUMN_DOCUMENT_ID,
        )
        private val DOC_COLUMNS = arrayOf(
            Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE,
            Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED, Document.COLUMN_FLAGS,
        )
    }

    private class Id(val space: String, val path: String) {
        val isSpaceRoot get() = path.isEmpty()
        val name get() = path.substringAfterLast('/')
        val parentPath get() = path.substringBeforeLast('/', "")
        val documentId get() = "$space/$path"
        fun child(name: String) = Id(space, if (path.isEmpty()) name else "$path/$name")
        val parent get() = if (isSpaceRoot) ROOT_DOC else Id(space, parentPath).documentId

        companion object {
            fun parse(documentId: String): Id {
                val slash = documentId.indexOf('/')
                if (documentId == ROOT_DOC || slash < 0) throw FileNotFoundException(documentId)
                return Id(documentId.substring(0, slash), documentId.substring(slash + 1))
            }
        }
    }

    private var client: AmanaClient? = null
    private var clientAccount = ""
    private val writers by lazy { HandlerThread("amana-writers").apply { start() } }

    @Synchronized
    private fun node(): AmanaClient {
        // The account in use may have changed since the connection was made.
        val account = Accounts.activeId(context!!)
        if (account != clientAccount) { client = null; clientAccount = account }
        client?.let { return it }
        return Config.connect(context!!).also { client = it }
    }

    /** Runs a call, turning the library's errors into what the system expects. */
    private fun <T> call(work: (AmanaClient) -> T): T = try {
        work(node())
    } catch (e: AmanaException.NotFound) {
        throw FileNotFoundException(e.message)
    } catch (e: AmanaException.AlreadyExists) {
        throw IOException(e.message)
    } catch (e: AmanaException.Network) {
        synchronized(this) { client = null }
        throw IOException(e.message)
    } catch (e: AmanaException) {
        throw IOException(e.message)
    } catch (e: IllegalStateException) {
        throw IOException(e.message)
    }

    override fun onCreate() = true

    override fun queryRoots(projection: Array<String>?): Cursor {
        val c = MatrixCursor(projection ?: ROOT_COLUMNS)
        c.newRow()
            .add(Root.COLUMN_ROOT_ID, ROOT_ID)
            .add(Root.COLUMN_FLAGS, Root.FLAG_SUPPORTS_CREATE or Root.FLAG_SUPPORTS_IS_CHILD)
            .add(Root.COLUMN_ICON, R.drawable.ic_amana)
            .add(Root.COLUMN_TITLE, "Amana")
            .add(Root.COLUMN_SUMMARY, context!!.getString(R.string.docs_root_summary))
            .add(Root.COLUMN_DOCUMENT_ID, ROOT_DOC)
        return c
    }

    private fun mimeOf(name: String): String =
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
            ?: "application/octet-stream"

    private fun MatrixCursor.addSpace(name: String, owned: Boolean) {
        newRow()
            .add(Document.COLUMN_DOCUMENT_ID, "$name/")
            .add(Document.COLUMN_DISPLAY_NAME, name)
            .add(Document.COLUMN_MIME_TYPE, Document.MIME_TYPE_DIR)
            .add(Document.COLUMN_SIZE, null)
            .add(Document.COLUMN_LAST_MODIFIED, null)
            .add(Document.COLUMN_FLAGS, if (owned) Document.FLAG_DIR_SUPPORTS_CREATE else 0)
    }

    private fun MatrixCursor.addEntry(id: Id, isDir: Boolean, size: Long, modified: Long, writable: Boolean) {
        val flags = when {
            isDir -> if (writable) Document.FLAG_DIR_SUPPORTS_CREATE or MOVABLE else 0
            else -> if (writable) Document.FLAG_SUPPORTS_WRITE or MOVABLE else 0
        }
        newRow()
            .add(Document.COLUMN_DOCUMENT_ID, id.documentId)
            .add(Document.COLUMN_DISPLAY_NAME, id.name)
            .add(Document.COLUMN_MIME_TYPE, if (isDir) Document.MIME_TYPE_DIR else mimeOf(id.name))
            .add(Document.COLUMN_SIZE, if (isDir) null else size)
            .add(Document.COLUMN_LAST_MODIFIED, if (modified == 0L) null else modified * 1000)
            .add(Document.COLUMN_FLAGS, flags)
    }

    private fun MatrixCursor.addRoot() {
        newRow()
            .add(Document.COLUMN_DOCUMENT_ID, ROOT_DOC)
            .add(Document.COLUMN_DISPLAY_NAME, "Amana")
            .add(Document.COLUMN_MIME_TYPE, Document.MIME_TYPE_DIR)
            .add(Document.COLUMN_SIZE, null)
            .add(Document.COLUMN_LAST_MODIFIED, null)
            .add(Document.COLUMN_FLAGS, Document.FLAG_DIR_SUPPORTS_CREATE)
    }

    override fun queryDocument(documentId: String, projection: Array<String>?): Cursor {
        val c = MatrixCursor(projection ?: DOC_COLUMNS)
        if (documentId == ROOT_DOC) { c.addRoot(); return c }
        val id = Id.parse(documentId)
        call { n ->
            val space = n.spaces().firstOrNull { it.name == id.space } ?: throw FileNotFoundException(documentId)
            if (id.isSpaceRoot) c.addSpace(space.name, space.owned)
            else {
                val e = n.list(id.space, id.parentPath).firstOrNull { it.name == id.name }
                    ?: throw FileNotFoundException(documentId)
                c.addEntry(id, e.isDir, e.size.toLong(), e.modified.toLong(), space.owned)
            }
        }
        return c
    }

    override fun queryChildDocuments(parentDocumentId: String, projection: Array<String>?, sortOrder: String?): Cursor {
        val c = MatrixCursor(projection ?: DOC_COLUMNS)
        c.setNotificationUri(context!!.contentResolver, DocumentsContract.buildChildDocumentsUri(AUTHORITY, parentDocumentId))
        call { n ->
            if (parentDocumentId == ROOT_DOC) n.spaces().forEach { c.addSpace(it.name, it.owned) }
            else {
                val id = Id.parse(parentDocumentId)
                val owned = n.spaces().firstOrNull { it.name == id.space }?.owned ?: false
                n.list(id.space, id.path).forEach {
                    c.addEntry(id.child(it.name), it.isDir, it.size.toLong(), it.modified.toLong(), owned)
                }
            }
        }
        return c
    }

    override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean {
        // The children of the root are the spaces: `<name>/`.
        if (parentDocumentId == ROOT_DOC) return documentId.indexOf('/') == documentId.length - 1 && documentId.length > 1
        val parent = parentDocumentId.trimEnd('/')
        return documentId.startsWith("$parent/") && documentId != parentDocumentId
    }

    private fun changed(parentDocumentId: String) {
        context!!.contentResolver.notifyChange(DocumentsContract.buildChildDocumentsUri(AUTHORITY, parentDocumentId), null)
    }

    private fun cacheFile(): File = File.createTempFile("doc", null, context!!.cacheDir)

    override fun openDocument(documentId: String, mode: String, signal: CancellationSignal?): ParcelFileDescriptor {
        val id = Id.parse(documentId)
        val writing = mode.contains('w') || mode.contains('a')
        // A space that is only shared with this account is read-only: refuse at once, instead of
        // letting the app believe its save worked.
        if (writing && call { n -> n.spaces().firstOrNull { it.name == id.space }?.owned } != true) {
            throw SecurityException(context!!.getString(R.string.docs_space_read_only, id.space))
        }
        val file = cacheFile()
        if (!writing || mode.contains('r') && !mode.contains('t')) {
            try { call { it.download(id.space, id.path, file.path) } }
            catch (e: FileNotFoundException) { if (!writing) { file.delete(); throw e } }
        }
        if (!writing) {
            // The open descriptor keeps the content readable: nothing is left in the cache after.
            return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).also { file.delete() }
        }

        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.parseMode(mode), Handler(writers.looper)) { error ->
            try {
                if (error != null) {
                    // The writing app broke off: what is in the file is not what it meant to save.
                    return@open
                }
                if (uploadWithRetries(id, file)) changed(Id(id.space, id.parentPath).documentId)
                else tell(context!!.getString(R.string.docs_save_lost, id.path.substringAfterLast('/')))
            } finally { file.delete() }
        }
    }

    /** The node may be briefly out of reach when the app closes its file: try again a little later. */
    private fun uploadWithRetries(id: Id, file: File): Boolean {
        for (attempt in 0 until 3) {
            if (attempt > 0) Thread.sleep(attempt * 2000L)
            try { call { it.upload(id.space, id.path, file.path) }; return true }
            catch (_: IOException) {}
            catch (_: AmanaException) {}
        }
        return false
    }

    private fun tell(message: String) {
        Handler(Looper.getMainLooper()).post { Toast.makeText(context!!, message, Toast.LENGTH_LONG).show() }
    }

    override fun createDocument(parentDocumentId: String, mimeType: String, displayName: String): String {
        val isDir = mimeType == Document.MIME_TYPE_DIR
        if (parentDocumentId == ROOT_DOC) {
            if (!isDir) throw IOException(context!!.getString(R.string.docs_only_space_here))
            val space = call { it.createSpace(displayName) }
            changed(ROOT_DOC)
            return "${space.name}/"
        }
        val id = Id.parse(parentDocumentId).child(displayName)
        if (isDir) {
            call { it.makeDir(id.space, id.path) }
        } else {
            val empty = cacheFile()
            try { call { it.upload(id.space, id.path, empty.path) } } finally { empty.delete() }
        }
        changed(parentDocumentId)
        return id.documentId
    }

    override fun renameDocument(documentId: String, displayName: String): String? {
        val id = Id.parse(documentId)
        if (id.isSpaceRoot) throw UnsupportedOperationException(context!!.getString(R.string.docs_space_no_rename))
        val target = Id(id.space, id.parentPath).child(displayName)
        call { it.rename(id.space, id.path, target.path) }
        changed(id.parent)
        return target.documentId
    }

    override fun moveDocument(sourceDocumentId: String, sourceParentDocumentId: String, targetParentDocumentId: String): String {
        val id = Id.parse(sourceDocumentId)
        if (id.isSpaceRoot || targetParentDocumentId == ROOT_DOC) throw UnsupportedOperationException(context!!.getString(R.string.docs_space_no_move))
        val parent = Id.parse(targetParentDocumentId)
        if (parent.space != id.space) throw UnsupportedOperationException(context!!.getString(R.string.docs_no_move_across))
        val target = parent.child(id.name)
        call { it.rename(id.space, id.path, target.path) }
        changed(sourceParentDocumentId)
        changed(targetParentDocumentId)
        return target.documentId
    }

    override fun deleteDocument(documentId: String) {
        val id = Id.parse(documentId)
        if (id.isSpaceRoot) throw UnsupportedOperationException(context!!.getString(R.string.docs_space_no_delete))
        call { it.delete(id.space, id.path) }
        changed(id.parent)
    }
}
