package fr.sentiens.amana.ui

import fr.sentiens.amana.core.*
import fr.sentiens.amana.*




/** Shares a file of a space with the app the person picks (messages, mail…), through the documents provider. */
fun shareWithSystem(ctx: android.app.Activity, space: String, path: String) {
    val mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(path.substringAfterLast('.', "").lowercase()) ?: "*/*"
    val uri = android.provider.DocumentsContract.buildDocumentUri(AmanaDocumentsProvider.AUTHORITY, "$space/$path")
    val send = android.content.Intent(android.content.Intent.ACTION_SEND).setType(mime)
        .putExtra(android.content.Intent.EXTRA_STREAM, uri)
        .addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION)
    send.clipData = android.content.ClipData.newRawUri(path.substringAfterLast('/'), uri)
    runCatching { ctx.startActivity(android.content.Intent.createChooser(send, ctx.s(R.string.share_title))) }
        .onFailure { ctx.toast(ctx.s(R.string.files_no_app)) }
}

/** Opens a file of a space in the app the system picks for it (a video player…), through the documents provider. */
fun openWithSystem(ctx: android.app.Activity, space: String, path: String) {
    val mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(path.substringAfterLast('.', "").lowercase()) ?: "*/*"
    val uri = android.provider.DocumentsContract.buildDocumentUri(AmanaDocumentsProvider.AUTHORITY, "$space/$path")
    ctx.toast(ctx.s(R.string.files_opening, path.substringAfterLast('/')))
    runCatching {
        ctx.startActivity(android.content.Intent.createChooser(
            android.content.Intent(android.content.Intent.ACTION_VIEW).setDataAndType(uri, mime).addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION), null))
    }.onFailure { ctx.toast(ctx.s(R.string.files_no_app)) }
}
