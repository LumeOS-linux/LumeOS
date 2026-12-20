package com.lume.connect.universal

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.util.Log
import java.io.FileNotFoundException

/**
 * The carried files, as `content://<app>.universal.files/<id>/<index>/<name>` (`id` is the
 * drag's own random id, never the bridge token). Not exported: an app reads them only with
 * the grant of the drop. A complete copy is served as a file (seekable); one still coming
 * is piped once it is complete.
 */
class DropProvider : ContentProvider() {
    override fun onCreate() = true

    private fun lookup(uri: Uri): Pair<Carried, CarriedFile> {
        val seg = uri.pathSegments
        if (seg.size < 2) throw FileNotFoundException(uri.toString())
        val carried = Carried.all[seg[0]] ?: throw FileNotFoundException("drag is over")
        val file = seg[1].toIntOrNull()?.let { carried.files.getOrNull(it) }
            ?: throw FileNotFoundException(uri.toString())
        return carried to file
    }

    override fun getType(uri: Uri): String? = runCatching { lookup(uri).second.mime }.getOrNull()

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        val (_, f) = lookup(uri)
        val cols = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val row = cols.map {
            when (it) {
                OpenableColumns.DISPLAY_NAME -> f.name
                OpenableColumns.SIZE -> f.size
                "mime_type" -> f.mime
                else -> null
            }
        }
        return MatrixCursor(cols, 1).apply { addRow(row) }
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        if (mode != "r") throw SecurityException("read only")
        val (carried, f) = lookup(uri)
        carried.complete(f.index)?.let {
            return ParcelFileDescriptor.open(it, ParcelFileDescriptor.MODE_READ_ONLY)
        }
        val (read, write) = ParcelFileDescriptor.createReliablePipe()
        Thread({
            runCatching {
                val file = carried.await(f.index, FETCH_WAIT_S) ?: throw FileNotFoundException("copy failed")
                file.inputStream().use { input ->
                    ParcelFileDescriptor.AutoCloseOutputStream(write).use { input.copyTo(it, 64 * 1024) }
                }
            }.onFailure {
                Log.w(TAG, "stream ${f.index} failed", it)
                runCatching { write.closeWithError(it.message ?: "failed") }
            }
        }, "lume-universal-stream").start()
        return read
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?) = 0
}
