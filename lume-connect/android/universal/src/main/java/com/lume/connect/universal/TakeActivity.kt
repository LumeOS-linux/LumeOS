package com.lume.connect.universal

import android.app.Activity
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.util.Log
import android.view.DragAndDropPermissions
import android.view.DragEvent
import android.view.WindowManager
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.DataOutputStream
import java.io.InputStreamReader
import java.net.InetAddress
import java.net.Socket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * Gets a drop the [Catcher] took (its [DragEvent], with the drag's grant) and sends its files
 * to the computer. Not exported. Only an activity may ask for the read grant
 * ([requestDragAndDropPermissions]); it then goes behind at once (it takes no input and
 * shows nothing) and stays alive, holding the grant, until the files are sent.
 *
 * Only `content:` URIs are read, through the content resolver (the grant covers exactly
 * them): nothing on the device is opened by a path. Each file goes on its own connection
 * (`put`), in chunks (`u32` big-endian length, bytes; a zero length ends it), only after
 * the computer has answered the offer with `send`.
 */
class TakeActivity : Activity() {
    private val main = Handler(Looper.getMainLooper())
    private var perms: DragAndDropPermissions? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE)
        // Re-created (the grant died with the old one) or started by anything but the catcher.
        val event = if (savedInstanceState == null) eventOf(intent) else null
        // Its own session, by id: never whatever catcher is up now.
        val session = Catcher.handedOff(intent.getIntExtra(EXTRA_SESSION, 0))
        if (event == null || session == null) {
            if (savedInstanceState == null) session?.failed("no drop")
            finish()
            return
        }
        perms = runCatching { requestDragAndDropPermissions(event) }.getOrNull()
        val clip = event.clipData
        val uris = (0 until (clip?.itemCount ?: 0))
            .mapNotNull { clip?.getItemAt(it)?.uri }
            .filter { it.scheme == "content" }
        Log.i(TAG, "take ${session.id}: ${uris.size} file(s), grant=${perms != null}")
        if (uris.isEmpty()) {
            session.failed("no files in the drop")
            finish()
            return
        }
        moveTaskToBack(true)
        Thread({ send(uris, session) }, "lume-universal-take").start()
    }

    @Suppress("DEPRECATION")
    private fun eventOf(intent: android.content.Intent): DragEvent? =
        if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(EXTRA_EVENT, DragEvent::class.java)
        else intent.getParcelableExtra(EXTRA_EVENT)

    private class Meta(val uri: Uri, val name: String, val size: Long, val mime: String)

    private fun describe(uri: Uri): Meta {
        var name: String? = null
        var size = -1L
        runCatching {
            contentResolver.query(
                uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null,
            )?.use { c ->
                if (c.moveToFirst()) {
                    val n = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    val s = c.getColumnIndex(OpenableColumns.SIZE)
                    if (n >= 0 && !c.isNull(n)) name = c.getString(n)
                    if (s >= 0 && !c.isNull(s)) size = c.getLong(s)
                }
            }
        }
        val mime = runCatching { contentResolver.getType(uri) }.getOrNull() ?: "application/octet-stream"
        return Meta(uri, name ?: uri.lastPathSegment ?: "file", size, mime)
    }

    private fun send(uris: List<Uri>, session: Catcher.Session) {
        val why = runCatching {
            val files = uris.map { describe(it) }
            val list = JSONArray()
            files.forEach { list.put(JSONObject().put("name", it.name).put("size", it.size).put("mime", it.mime)) }
            val answered = CountDownLatch(1)
            var go = false
            session.offer(list) { ok ->
                go = ok
                answered.countDown()
            }
            if (!answered.await(ANSWER_WAIT_S, TimeUnit.SECONDS)) error("no answer to the offer")
            if (!go) error("the computer refused the files")
            files.forEachIndexed { i, f -> put(f, i, session.port, session.token) }
            null
        }.exceptionOrNull()
        if (why == null) {
            Log.i(TAG, "take: every file sent")
            session.sent()
        } else {
            Log.w(TAG, "take: $why")
            session.failed(why.message ?: why.toString())
        }
        main.post { finish() }
    }

    private fun put(f: Meta, index: Int, port: Int, token: String) {
        Socket(InetAddress.getLoopbackAddress(), port).use { s ->
            s.soTimeout = (ANSWER_WAIT_S * 1000).toInt()
            val out = DataOutputStream(s.getOutputStream().buffered(CHUNK + 8))
            val hello = JSONObject().put("t", "put").put("token", token).put("index", index)
            out.write((hello.toString() + "\n").toByteArray())
            val input = contentResolver.openInputStream(f.uri) ?: error("${f.name} cannot be read")
            input.use {
                val buf = ByteArray(CHUNK)
                while (true) {
                    val n = it.read(buf)
                    if (n < 0) break
                    if (n == 0) continue
                    out.writeInt(n)
                    out.write(buf, 0, n)
                }
            }
            out.writeInt(0)
            out.flush()
            // The computer says it has the whole file.
            val ok = BufferedReader(InputStreamReader(s.getInputStream())).readLine()
            if (ok == null || !ok.contains("\"ok\"")) error("${f.name} not taken")
        }
    }

    override fun onDestroy() {
        perms?.release()
        perms = null
        super.onDestroy()
    }

    companion object {
        const val EXTRA_EVENT = "com.lume.connect.universal.event"
        const val EXTRA_SESSION = "com.lume.connect.universal.session"
        private const val CHUNK = 256 * 1024
        private const val ANSWER_WAIT_S = 30L
    }
}
