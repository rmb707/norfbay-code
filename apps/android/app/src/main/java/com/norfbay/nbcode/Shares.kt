package com.norfbay.nbcode

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.util.Base64
import android.webkit.MimeTypeMap
import android.widget.Toast
import java.io.File
import java.util.UUID
import kotlin.concurrent.thread
import org.json.JSONArray
import org.json.JSONObject

/** What was shared into the app, kept until it is in a message. */
object Shares {
    /** More than this doesn't go through the page. */
    const val MOST_BYTES = 25L * 1024 * 1024
    private const val TEXT = "nbtext"

    private fun folder(context: Context) = File(context.filesDir, "shared")

    fun items(context: Context): List<File> =
        folder(context).listFiles().orEmpty().sortedBy { it.lastModified() }.mapNotNull { it.listFiles()?.firstOrNull() }

    fun isText(file: File) = file.extension == TEXT

    fun clear(context: Context) {
        folder(context).deleteRecursively()
    }

    private fun place(context: Context, name: String): File {
        val safe = name.replace('/', '_').trimStart('.').ifEmpty { "file" }
        return File(folder(context), UUID.randomUUID().toString()).apply { mkdirs() }.resolve(safe)
    }

    fun keepText(context: Context, text: String) = place(context, "shared.$TEXT").writeText(text)

    fun keep(context: Context, uri: Uri) {
        // Only what another app hands out. A `file:` address could name this app's own files.
        require(uri.scheme == "content")
        var name = context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: "file"
        if ('.' !in name) MimeTypeMap.getSingleton().getExtensionFromMimeType(context.contentResolver.getType(uri))?.let { name += ".$it" }
        // Under another name until it is whole, or half a file would wait to be added.
        val part = File(context.cacheDir, "${UUID.randomUUID()}.part")
        var size = 0L
        context.contentResolver.openInputStream(uri)!!.use { from ->
            part.outputStream().use { out ->
                val part = ByteArray(64 * 1024)
                while (true) {
                    val read = from.read(part)
                    if (read < 0) break
                    size += read
                    if (size > MOST_BYTES) break
                    out.write(part, 0, read)
                }
            }
        }
        if (size > MOST_BYTES) {
            part.delete()
            error("too big")
        }
        check(part.renameTo(place(context, name)))
    }

    /** As `window.__nbShare` takes it, or null when all of it together is too much. */
    fun forPage(files: List<File>): String? {
        if (files.sumOf { it.length() } > MOST_BYTES) return null
        val texts = JSONArray(files.filter(::isText).map { it.readText() })
        val others = JSONArray(files.filterNot(::isText).map {
            JSONObject()
                .put("name", it.name)
                .put("type", MimeTypeMap.getSingleton().getMimeTypeFromExtension(it.extension.lowercase()) ?: "application/octet-stream")
                .put("base64", Base64.encodeToString(it.readBytes(), Base64.NO_WRAP))
        })
        return "$texts, $others"
    }
}

/** "Share, NB Code" in another app: keeps what was shared and opens NB Code. Nothing leaves the device here. */
class ShareActivity : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val shared = intent
        // What another app shares can be read only while this one is there, so copy before closing.
        thread {
            val uris = uris(shared)
            val lost = uris.count { runCatching { Shares.keep(this, it) }.isFailure }
            // A caption comes along with a file, and with several it may be a list.
            val texts = shared.getCharSequenceExtra(Intent.EXTRA_TEXT)?.let(::listOf) ?: shared.getCharSequenceArrayListExtra(Intent.EXTRA_TEXT).orEmpty()
            texts.forEach { Shares.keepText(this, it.toString()) }
            runOnUiThread {
                if (lost > 0) Toast.makeText(this, "Not added: $lost of ${uris.size}. A file can have 25 MB at most.", Toast.LENGTH_LONG).show()
                startActivity(
                    Intent(this, MainActivity::class.java)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP),
                )
                finish()
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun uris(intent: Intent): List<Uri> = if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
        if (Build.VERSION.SDK_INT >= 33) intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
        else intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
    } else {
        listOfNotNull(if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java) else intent.getParcelableExtra(Intent.EXTRA_STREAM))
    }
}
