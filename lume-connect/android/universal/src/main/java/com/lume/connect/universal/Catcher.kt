package com.lume.connect.universal

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.PixelFormat
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.DragEvent
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.io.OutputStream
import java.net.InetAddress
import java.net.Socket

/**
 * Started by lume-universal (`am start`, shell only: it requires `android.permission.DUMP`)
 * when a button held on the device moves: something may be dragged there, toward the
 * desktop. It puts up the [Catcher] strip and goes at once (nothing of it stays on screen).
 */
class CatchActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val port = intent.getIntExtra("port", 0)
        val token = intent.getStringExtra("token")
        val edge = intent.getStringExtra("edge") ?: "left"
        if (savedInstanceState == null && port > 0 && !token.isNullOrEmpty()) {
            Catcher.start(applicationContext, port, token, edge)
        }
        finish()
    }
}

/**
 * The catcher of a drag on the device that goes to the desktop: a thin overlay strip on the
 * screen edge that faces the desktop (`TYPE_APPLICATION_OVERLAY`: only if the user allowed
 * "Display over other apps" in the app, see [DragToComputer]). Android hands it the drag like
 * any window (also when it shows up mid-drag). It says when a drag is over it; only once the
 * computer has asked it to take the drop (the pointer goes to the desktop with it, and the
 * button comes up here right after) does it accept the drop, and hands it to [TakeActivity],
 * which gets the read grant and sends the files. Any other drop on it is refused: dropping on
 * the edge does nothing.
 *
 * Each start is a [Session] of its own (its link, its token, its state). At most one has the
 * strip; the ones whose drop went to a [TakeActivity] live on, by id, until their files are
 * sent, so a new drag never cuts nor ends an earlier one still sending.
 *
 * Control lines (JSON) on 127.0.0.1:<port> (`adb reverse`): out `hello`, `over`, `out`,
 * `taking`, `offer`, `sent`, `failed`; in `catch`, `take`, `send`, `refuse`, `close`.
 * Everything here runs on the main thread, except [Session.offer], [Session.sent] and
 * [Session.failed], which [TakeActivity] calls from its sending thread.
 */
internal object Catcher {
    private val main = Handler(Looper.getMainLooper())
    private var nextId = 1
    /** The session that has the strip. */
    private var current: Session? = null
    /** Sessions whose drop a [TakeActivity] is sending. */
    private val handedOff = HashMap<Int, Session>()

    fun start(ctx: Context, port: Int, token: String, edge: String) {
        current?.stop()
        val s = Session(nextId++, ctx.applicationContext, port, token)
        current = s
        s.up(edge)
    }

    /** The session whose drop [TakeActivity] got (main thread). */
    fun handedOff(id: Int): Session? = handedOff[id]

    private const val MAX_UP_MS = 120_000L

    class Session(val id: Int, private val ctx: Context, val port: Int, val token: String) {
        private val link = Link()
        private var strip: View? = null
        private var wm: WindowManager? = null
        /** The computer asked for the next drop. */
        private var taking = false
        /** A drop went to [TakeActivity]: the session stays until it is done. */
        private var handed = false
        private var closed = false
        /** The answer to the offer, for [TakeActivity]. */
        @Volatile private var onAnswer: ((Boolean) -> Unit)? = null

        /** Never left up: a held drag does not last this long. */
        private val expire = Runnable {
            if (!handed) {
                Log.i(TAG, "catcher $id expired")
                stop()
            }
        }

        fun up(edge: String) {
            link.start()
            if (!DragToComputer.allowed(ctx)) {
                Log.w(TAG, "catcher: no overlay permission")
                // Said on the device, now and then: the user turns it on in the app.
                if (DragToComputer.tellNow(ctx)) {
                    android.widget.Toast.makeText(ctx, R.string.universal_overlay_off, android.widget.Toast.LENGTH_LONG).show()
                }
                end("no overlay permission")
                return
            }
            val w = ctx.getSystemService(WindowManager::class.java)
            val v = View(ctx)
            v.setOnDragListener { _, e -> onDrag(e) }
            val thick = (4 * ctx.resources.displayMetrics.density).toInt().coerceAtLeast(6)
            val vertical = edge == "left" || edge == "right"
            val lp = WindowManager.LayoutParams(
                if (vertical) thick else WindowManager.LayoutParams.MATCH_PARENT,
                if (vertical) WindowManager.LayoutParams.MATCH_PARENT else thick,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                PixelFormat.TRANSLUCENT,
            )
            lp.gravity = when (edge) {
                "right" -> Gravity.END or Gravity.TOP
                "top" -> Gravity.TOP or Gravity.START
                "bottom" -> Gravity.BOTTOM or Gravity.START
                else -> Gravity.START or Gravity.TOP
            }
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            lp.fitInsetsTypes = 0
            lp.title = "Lume Universal catcher"
            runCatching { w.addView(v, lp) }.onFailure {
                Log.w(TAG, "catcher: cannot add the strip: $it")
                end("strip refused")
                return
            }
            wm = w
            strip = v
            Log.i(TAG, "catcher $id up on the $edge edge")
            main.postDelayed(expire, MAX_UP_MS)
        }

        private fun removeStrip() {
            strip?.let { s -> runCatching { wm?.removeView(s) } }
            strip = null
        }

        /** Everything goes: the strip, the link (its token with it), a pending offer. */
        fun stop() {
            if (closed) return
            closed = true
            main.removeCallbacks(expire)
            removeStrip()
            link.close()
            taking = false
            onAnswer?.invoke(false)
            onAnswer = null
            if (current === this) current = null
            handedOff.remove(id)
        }

        private fun end(why: String) {
            link.send(JSONObject().put("t", "failed").put("why", why))
            stop()
        }

        private fun tint(on: Boolean) {
            strip?.setBackgroundColor(if (on) Color.argb(150, 80, 150, 255) else Color.TRANSPARENT)
        }

        private fun onDrag(e: DragEvent): Boolean {
            when (e.action) {
                DragEvent.ACTION_DRAG_STARTED -> return true
                DragEvent.ACTION_DRAG_ENTERED -> {
                    tint(true)
                    link.send(JSONObject().put("t", "over"))
                }
                DragEvent.ACTION_DRAG_EXITED -> {
                    tint(false)
                    link.send(JSONObject().put("t", "out"))
                }
                DragEvent.ACTION_DROP -> {
                    tint(false)
                    if (!taking || handed || closed) {
                        Log.i(TAG, "catcher: a drop nobody asked for, refused")
                        return false
                    }
                    handed = true
                    handedOff[id] = this
                    if (current === this) current = null
                    // Not while it dispatches this very event.
                    main.post { removeStrip() }
                    // The read grant needs an activity: the event (with its grant) goes to one.
                    val i = Intent(ctx, TakeActivity::class.java)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_ANIMATION)
                        .putExtra(TakeActivity.EXTRA_EVENT, e)
                        .putExtra(TakeActivity.EXTRA_SESSION, id)
                    runCatching { ctx.startActivity(i) }.onFailure {
                        Log.w(TAG, "catcher: cannot hand the drop over: $it")
                        main.post { end("hand-off refused") }
                        return false
                    }
                    return true
                }
                DragEvent.ACTION_DRAG_ENDED -> tint(false)
            }
            return true
        }

        private fun onCommand(msg: JSONObject) {
            if (closed) return
            when (msg.optString("t")) {
                "take" -> {
                    taking = true
                    link.send(JSONObject().put("t", "taking"))
                }
                "send" -> answer(true)
                "refuse" -> answer(false)
                // A drop being sent keeps the session until it is done.
                "close" -> if (!handed) stop()
            }
        }

        private fun answer(ok: Boolean) {
            val a = onAnswer ?: return
            onAnswer = null
            a(ok)
        }

        /** [TakeActivity]: the files of the drop; `answer` gets whether to send them. */
        fun offer(files: org.json.JSONArray, answer: (Boolean) -> Unit) {
            onAnswer = answer
            link.send(JSONObject().put("t", "offer").put("files", files))
            // Stopped meanwhile: nobody will answer.
            main.post { if (closed) answer(false) }
        }

        fun sent() {
            link.send(JSONObject().put("t", "sent"))
            main.post { stop() }
        }

        fun failed(why: String) {
            link.send(JSONObject().put("t", "failed").put("why", why))
            main.post { stop() }
        }

        /** The control connection, read on its own thread; commands run on the main thread. */
        private inner class Link {
            @Volatile private var socket: Socket? = null
            @Volatile private var out: OutputStream? = null
            private val writer = java.util.concurrent.Executors.newSingleThreadExecutor()
            @Volatile private var shut = false

            /** Connects on the writer, so what is sent meanwhile queues behind the hello. */
            fun start() {
                runCatching {
                    writer.execute {
                        runCatching {
                            val s = Socket(InetAddress.getLoopbackAddress(), port)
                            s.tcpNoDelay = true
                            socket = s
                            out = s.getOutputStream().also {
                                it.write((JSONObject().put("t", "hello").put("token", token).toString() + "\n").toByteArray())
                                it.flush()
                            }
                            Thread({ read(s) }, "lume-universal-catch").start()
                        }.onFailure {
                            if (!shut) Log.w(TAG, "catcher link: $it")
                            main.post { stop() }
                        }
                    }
                }
            }

            private fun read(s: Socket) {
                runCatching {
                    val r = BufferedReader(InputStreamReader(s.getInputStream()))
                    while (true) {
                        val line = r.readLine() ?: break
                        val msg = runCatching { JSONObject(line) }.getOrNull() ?: continue
                        main.post { onCommand(msg) }
                    }
                }.onFailure { if (!shut) Log.w(TAG, "catcher link: $it") }
                // Without its link the session is over: the computer forgot its token.
                main.post { stop() }
            }

            fun send(msg: JSONObject) {
                val bytes = (msg.toString() + "\n").toByteArray()
                runCatching { writer.execute { runCatching { out?.run { write(bytes); flush() } } } }
            }

            /** After what is queued has gone out. */
            fun close() {
                shut = true
                runCatching {
                    writer.execute { runCatching { socket?.close() } }
                    writer.shutdown()
                }
            }
        }
    }
}
