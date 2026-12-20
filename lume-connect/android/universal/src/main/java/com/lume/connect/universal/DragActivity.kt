package com.lume.connect.universal

import android.app.Activity
import android.content.ClipData
import android.content.ClipDescription
import android.content.Intent
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Point
import android.graphics.RectF
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.DragEvent
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.io.OutputStream
import java.net.InetAddress
import java.net.Socket

/**
 * Started by lume-universal (`am start`, shell only) when the desktop pointer brings files
 * to the device. Invisible over the current app. It connects back to the computer, gets
 * the list, says "ready", and the mouse button goes down on it: that press starts a
 * global Android drag of the files (content URIs of [DropProvider], readable by the app
 * that takes the drop). The window then stops taking input, so the drag moves over the
 * apps below. A drop no app takes saves the files in Downloads.
 *
 * Control lines (JSON), on a TCP connection to 127.0.0.1:<port> (`adb reverse`):
 * out `hello`, `ready`, `dragging`, `failed`, `ended`, `cancelled`, `saved`;
 * in `files`, `cancel`, `close`.
 */
class DragActivity : Activity() {
    private val main = Handler(Looper.getMainLooper())
    private var link: Link? = null
    private var carried: Carried? = null
    private var dragging = false
    private var ready = false
    /** The window is shown and has the input: a press now lands here, not on the app below. */
    private var focused = false
    private lateinit var root: View

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS)
        root = object : View(this) {
            override fun onTouchEvent(event: MotionEvent): Boolean {
                if (event.actionMasked == MotionEvent.ACTION_DOWN) {
                    Log.i(TAG, "button down (ready=$ready)")
                    startDrag()
                }
                return true
            }
        }
        root.setOnDragListener { _, e -> onDrag(e) }
        root.setOnHoverListener { _, _ ->
            if (waiting) inputIsOurs("hover")
            false
        }
        setContentView(root)
        begin(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        // A new drag while an old one is still here: the old one is over, and nothing of
        // it may reach the new one (its list, a "ready" for it, its fallback timer).
        if (dragging) root.cancelDragAndDrop()
        root.removeCallbacks(inputFallback)
        val oldLink = link
        val old = carried
        if (old != null && (delivered || saving)) {
            // Dropped already: its copies finish (its token with them), then it goes;
            // delivered copies stay a while for the app that took them, a save releases
            // its own.
            Thread({
                old.awaitAll(FETCH_WAIT_S)
                oldLink?.close()
            }, "lume-universal-delivered").start()
            if (delivered) old.releaseAfter(DELIVERED_KEEP_MS)
        } else {
            old?.release()
            oldLink?.close()
        }
        delivered = false
        saving = false
        link = null
        carried = null
        cancelling = false
        dragging = false
        ended = false
        ready = false
        focused = false
        waiting = false
        setTouchable(true)
        begin(intent)
        // Already focused (reused): wait for the hover again.
        if (root.hasWindowFocus()) onWindowFocusChanged(true)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        Log.i(TAG, "window focus $hasFocus")
        if (hasFocus && !focused && !waiting) {
            // Focus is not enough: while the window is being shown, input may still
            // go to the app below, and the press would click there. The pointer's
            // own hover over this window proves it is ours; a pointer at rest gets
            // the benefit of the doubt after a while.
            waiting = true
            root.postDelayed(inputFallback, INPUT_FALLBACK_MS)
        }
    }

    private var waiting = false
    private val inputFallback = Runnable { inputIsOurs("no hover, timed out") }

    private fun inputIsOurs(why: String) {
        if (focused) return
        Log.i(TAG, "input is ours ($why)")
        focused = true
        maybeReady()
    }

    /** "ready" once both the list has come and the window takes the input (launching takes ~1 s). */
    private fun maybeReady() {
        if (ready || !focused || carried == null || dragging) return
        ready = true
        Log.i(TAG, "ready for the button")
        link?.send(JSONObject().put("t", "ready"))
    }

    override fun onDestroy() {
        main.removeCallbacks(giveUp)
        // Delivered: kept a while for the app that took the drop; being saved: the save
        // releases it; anything else (cancelled, failed, expired, closed): gone now.
        carried?.let { c ->
            when {
                delivered -> c.releaseAfter(DELIVERED_KEEP_MS)
                saving -> {}
                else -> c.release()
            }
        }
        link?.close()
        super.onDestroy()
    }

    private fun begin(intent: Intent) {
        val port = intent.getIntExtra("port", 0)
        val token = intent.getStringExtra("token")
        if (port <= 0 || token.isNullOrEmpty()) {
            finish()
            return
        }
        link = Link(port, token).also { it.start() }
        // Never left covering the screen: a drag starts within ~2 s of the launch, or
        // the window goes (the desktop then saves the files in Downloads on release).
        main.removeCallbacks(giveUp)
        main.postDelayed(giveUp, GIVE_UP_MS)
    }

    /** The Android drag is over; the window stays only until the copies are done. */
    private var ended = false
    /** An app took the drop. */
    private var delivered = false
    /** No app took it: being saved in Downloads. */
    private var saving = false

    private val giveUp = Runnable {
        if (dragging || ended || isFinishing) return@Runnable
        Log.w(TAG, "no drag after ${GIVE_UP_MS} ms: closing")
        link?.send(JSONObject().put("t", "failed").put("why", "timed out"))
        link?.close()
        finish()
    }

    private fun startDrag() {
        val c = carried ?: return
        // A cancel may come before the press it races with: the press then starts nothing.
        if (dragging || !ready || cancelling || isFinishing) return
        val auth = "$packageName.universal.files"
        val uris = c.files.map {
            Uri.Builder().scheme("content").authority(auth)
                .appendPath(c.id).appendPath(it.index.toString()).appendPath(it.name).build()
        }
        val mimes = c.files.map { it.mime }.distinct().toTypedArray()
        val clip = ClipData(ClipDescription(getString(R.string.universal_drag_label), mimes), ClipData.Item(uris[0]))
        uris.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
        val flags = View.DRAG_FLAG_GLOBAL or View.DRAG_FLAG_GLOBAL_URI_READ
        val label = if (c.files.size == 1) c.files[0].name
        else resources.getQuantityString(R.plurals.universal_files, c.files.size, c.files.size)
        dragging = root.startDragAndDrop(clip, Shadow(root, label), null, flags)
        Log.i(TAG, "drag of ${c.files.size} file(s) started: $dragging")
        if (dragging) {
            // The drag has the input now; the apps below must be the drop targets. Not
            // taking input is not enough: Android finds drag targets through input
            // routing, and a visible activity's input sink (no touches through to
            // another app's activity) covers the whole screen. Its task goes behind;
            // the window stays alive for ACTION_DRAG_ENDED.
            setTouchable(false)
            moveTaskToBack(true)
            link?.send(JSONObject().put("t", "dragging"))
        } else {
            // Not left covering the screen: the desktop saves the files on release.
            link?.send(JSONObject().put("t", "failed").put("why", "startDragAndDrop refused"))
            finish()
        }
    }

    private fun onDrag(e: DragEvent): Boolean {
        if (e.action != DragEvent.ACTION_DRAG_LOCATION) Log.d(TAG, "own window: drag action ${e.action}")
        when (e.action) {
            DragEvent.ACTION_DRAG_STARTED -> return true
            DragEvent.ACTION_DRAG_ENDED -> {
                if (!dragging) return true
                dragging = false
                ended = true
                val accepted = e.result
                link?.send(JSONObject().put("t", "ended").put("accepted", accepted))
                val c = carried
                when {
                    // Its bridge token lives as long as this window (the link): it goes
                    // once the copies are complete, not before.
                    // Only if no newer drag has taken the window meanwhile.
                    accepted && c != null -> {
                        delivered = true
                        Thread({
                            c.awaitAll(FETCH_WAIT_S)
                            main.post { if (carried === c) finish() }
                        }, "lume-universal-delivered").start()
                    }
                    !accepted && c != null && !cancelling -> {
                        saving = true
                        val l = link
                        saveToDownloads(this, c) { names ->
                            l?.send(JSONObject().put("t", "saved").put("names", org.json.JSONArray(names)))
                            c.release()
                            main.post { if (carried === c) finish() }
                        }
                    }
                    else -> finish()
                }
                return true
            }
        }
        return false
    }

    private var cancelling = false

    private fun onCommand(msg: JSONObject) {
        when (msg.optString("t")) {
            "files" -> {
                val l = link ?: return
                val c = Carried.create(this, l.token, l.port, Carried.parseFiles(msg))
                Log.i(TAG, "list of ${c.files.size} file(s)")
                carried = c
                c.prefetch()
                maybeReady()
            }
            "cancel" -> {
                cancelling = true
                if (dragging) root.cancelDragAndDrop()
                dragging = false
                carried?.release()
                link?.send(JSONObject().put("t", "cancelled"))
                finish()
            }
            // A dropped drag stays until its copies are done (its token goes with this window).
            "close" -> if (!dragging && !delivered && !saving) finish()
        }
    }

    private fun setTouchable(on: Boolean) {
        if (on) window.clearFlags(WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE)
        else window.addFlags(WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE)
    }

    /** The control connection, read on its own thread; commands run on the main thread. */
    private inner class Link(val port: Int, val token: String) {
        @Volatile private var socket: Socket? = null
        @Volatile private var out: OutputStream? = null
        /** One writer, so lines leave in order ("ended" before "saved"). */
        private val writer = java.util.concurrent.Executors.newSingleThreadExecutor()

        fun start() {
            Thread({
                runCatching {
                    val s = Socket(InetAddress.getLoopbackAddress(), port)
                    s.tcpNoDelay = true
                    socket = s
                    out = s.getOutputStream()
                    send(JSONObject().put("t", "hello").put("token", token))
                    val r = BufferedReader(InputStreamReader(s.getInputStream()))
                    while (true) {
                        val line = r.readLine() ?: break
                        val msg = runCatching { JSONObject(line) }.getOrNull() ?: continue
                        main.post { if (link === this) onCommand(msg) }
                    }
                }.onFailure { if (!closed) Log.w(TAG, "control link: $it") }
                main.post { if (link === this && !dragging && !delivered && !saving) finish() }
            }, "lume-universal-link").start()
        }

        fun send(msg: JSONObject) {
            val bytes = (msg.toString() + "\n").toByteArray()
            runCatching { writer.execute { runCatching { out?.run { write(bytes); flush() } } } }
        }

        @Volatile private var closed = false

        /** After what is queued has gone out. */
        fun close() {
            closed = true
            runCatching {
                writer.execute { runCatching { socket?.close() } }
                writer.shutdown()
            }
        }
    }

    private companion object {
        const val INPUT_FALLBACK_MS = 800L
        const val GIVE_UP_MS = 8_000L
        /** A dropped drag's copies stay this long for the app that took them. */
        const val DELIVERED_KEEP_MS = 120_000L
    }

    /** A rounded chip with the file name (or the count) under the pointer. */
    private class Shadow(view: View, private val label: String) : View.DragShadowBuilder(view) {
        private val density = view.resources.displayMetrics.density
        private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.WHITE
            textSize = 15 * density
        }
        private val back = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.argb(230, 40, 44, 52) }
        private val shown = label.take(40)
        private val w = (text.measureText(shown) + 32 * density).toInt()
        private val h = (40 * density).toInt()

        override fun onProvideShadowMetrics(size: Point, touch: Point) {
            size.set(w, h)
            touch.set((12 * density).toInt(), (12 * density).toInt())
        }

        override fun onDrawShadow(canvas: Canvas) {
            val r = 12 * density
            canvas.drawRoundRect(RectF(0f, 0f, w.toFloat(), h.toFloat()), r, r, back)
            canvas.drawText(shown, 16 * density, h / 2f - (text.ascent() + text.descent()) / 2, text)
        }
    }
}
