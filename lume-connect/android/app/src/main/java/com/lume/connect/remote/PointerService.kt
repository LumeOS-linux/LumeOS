package com.lume.connect.remote

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.annotation.SuppressLint
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PixelFormat
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.KeyEvent
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import com.lume.connect.LumeApp
import kotlin.math.abs

/**
 * The desktop's pointer and keyboard on this device with nothing but this app: a pointer drawn
 * over everything, touches where it presses, and text in the field that has the cursor. Android
 * gives an app no more than that: no hover, no right button, and keys only where there is text.
 *
 * Only the person turns it on, in Android's accessibility settings. It does something only while
 * the paired desktop's pointer is here ([UniversalLink]); it asks for no window content and
 * listens to no event.
 */
class PointerService : AccessibilityService() {
    // Not held back by the frame's own barrier: a move goes into the next frame.
    private val main = Handler.createAsync(Looper.getMainLooper())
    private var cursor: Cursor? = null
    private var buttons = 0
    /** Keys down in a field, as the desktop names them. */
    private val held = mutableSetOf<Int>()
    private var stroke: GestureDescription.StrokeDescription? = null
    private val finger = Finger(SystemClock::uptimeMillis, { ms, go -> main.postDelayed(go, ms) }, ::perform)

    override fun onServiceConnected() {
        instance = this
        (application as LumeApp).universal.changed()
    }

    override fun onUnbind(intent: Intent?): Boolean {
        gone()
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        gone()
        super.onDestroy()
    }

    private fun gone() {
        if (instance !== this) return
        instance = null
        over()
        (application as LumeApp).universal.changed()
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {}

    override fun onInterrupt() {}

    /** From any thread; in order. */
    fun take(m: FromDesktop) {
        main.post { handle(m) }
    }

    private fun handle(m: FromDesktop) {
        when (m) {
            FromDesktop.Enter -> if (cursor == null) cursor = Cursor(this).takeIf(Cursor::show)
            FromDesktop.Leave -> over()
            is FromDesktop.Pointer -> pointer(m)
            is FromDesktop.Text -> type(m.text)
            is FromDesktop.Key -> key(m)
            else -> {}
        }
    }

    /** The visit is over, however: nothing of it is still down or to come. */
    private fun over() {
        // Also with no button down: a second tap or a scroll may be waiting its turn.
        finger.lift()
        buttons = 0
        held.toList().forEach { key(FromDesktop.Key(it, 0, false)) }
        held.clear()
        cursor?.remove()
        cursor = null
    }

    /** Nothing was heard for a while: a key held would go on writing, and later a finger pressing. */
    fun letGo(all: Boolean) {
        main.post {
            held.toList().forEach { key(FromDesktop.Key(it, 0, false)) }
            if (all) {
                finger.lift()
                buttons = 0
            }
        }
    }

    private fun pointer(m: FromDesktop.Pointer) {
        // Only in a visit, whatever comes.
        val c = cursor ?: return
        if (!m.x.isFinite() || !m.y.isFinite()) return
        c.move(m.x, m.y)
        val was = buttons and 1
        val now = m.buttons and 1
        buttons = m.buttons
        when {
            was == 0 && now != 0 -> finger.press(m.x, m.y)
            was != 0 && now == 0 -> finger.release(m.x, m.y)
            else -> finger.move(m.x, m.y)
        }
        if (m.wheel != 0 || m.pan != 0) {
            val step = STEP_DP * resources.displayMetrics.density
            finger.wheel(m.x, m.y, -m.pan * step, m.wheel * step)
        }
    }

    private fun perform(p: Finger.Piece) {
        val (w, h) = UniversalLink.screen(this)
        // The finger of a scroll may be asked past the screen, which a gesture may not be.
        fun x(v: Float) = v.coerceIn(0f, w - 1f)
        fun y(v: Float) = v.coerceIn(0f, h - 1f)
        val path = Path().apply {
            moveTo(x(p.x0), y(p.y0))
            if (abs(p.x0 - p.x1) > 0f || abs(p.y0 - p.y1) > 0f) lineTo(x(p.x1), y(p.y1))
        }
        val ok = runCatching {
            val before = stroke
            val s = if (p.first || before == null) GestureDescription.StrokeDescription(path, 0, p.ms, !p.last)
            else before.continueStroke(path, 0, p.ms, !p.last)
            stroke = s.takeUnless { p.last }
            dispatchGesture(GestureDescription.Builder().addStroke(s).build(), object : GestureResultCallback() {
                override fun onCompleted(g: GestureDescription?) = finger.done()
                override fun onCancelled(g: GestureDescription?) {
                    stroke = null
                    finger.cancelled()
                }
            }, main)
        }.onFailure { Log.w(TAG, "gesture refused: $it") }.getOrDefault(false)
        if (!ok) {
            stroke = null
            main.post { finger.cancelled() }
        }
    }

    @SuppressLint("NewApi")
    private fun field() =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            inputMethod?.takeIf { it.currentInputStarted }?.currentInputConnection
        } else {
            null
        }

    private fun type(text: String) {
        if (cursor == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        field()?.commitText(text, 1, null)
    }

    private fun key(k: FromDesktop.Key) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val code = UniversalKeys.keyCode(k.code) ?: return
        // A key that comes up after the visit still comes up.
        if (cursor == null && k.pressed) return
        val field = field()
        if (field == null || code == KeyEvent.KEYCODE_ESCAPE) {
            if (k.pressed && k.mods == 0) global(code)?.let(::performGlobalAction)
            return
        }
        if (k.pressed && k.mods == FromDesktop.CTRL) {
            val menu = when (code) {
                KeyEvent.KEYCODE_A -> android.R.id.selectAll
                KeyEvent.KEYCODE_C -> android.R.id.copy
                KeyEvent.KEYCODE_X -> android.R.id.cut
                KeyEvent.KEYCODE_V -> android.R.id.paste
                else -> null
            }
            if (menu != null) {
                field.performContextMenuAction(menu)
                return
            }
        }
        if (k.pressed) held += k.code else held -= k.code
        val t = SystemClock.uptimeMillis()
        val action = if (k.pressed) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
        field.sendKeyEvent(
            KeyEvent(t, t, action, code, 0, UniversalKeys.metaState(k.mods), -1, 0, KeyEvent.FLAG_SOFT_KEYBOARD)
        )
    }

    /** What a key does with no text field: Android lets the service move the focus and go back. */
    private fun global(code: Int): Int? = when (code) {
        KeyEvent.KEYCODE_ESCAPE -> GLOBAL_ACTION_BACK
        KeyEvent.KEYCODE_DPAD_UP -> GLOBAL_ACTION_DPAD_UP
        KeyEvent.KEYCODE_DPAD_DOWN -> GLOBAL_ACTION_DPAD_DOWN
        KeyEvent.KEYCODE_DPAD_LEFT -> GLOBAL_ACTION_DPAD_LEFT
        KeyEvent.KEYCODE_DPAD_RIGHT -> GLOBAL_ACTION_DPAD_RIGHT
        KeyEvent.KEYCODE_ENTER -> GLOBAL_ACTION_DPAD_CENTER
        else -> null
    }

    /** The pointer, on a layer of its own that takes no touch. */
    private class Cursor(private val service: AccessibilityService) {
        private val wm = service.getSystemService(Context.WINDOW_SERVICE) as WindowManager
        private val size = (24 * service.resources.displayMetrics.density).toInt()
        private val arrow = Arrow(service)
        private val layer = android.widget.FrameLayout(service).apply {
            addView(arrow, size, size)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
        }
        private val origin = IntArray(2)

        fun show(): Boolean {
            val lp = WindowManager.LayoutParams(
                WindowManager.LayoutParams.MATCH_PARENT, WindowManager.LayoutParams.MATCH_PARENT,
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                PixelFormat.TRANSLUCENT,
            ).apply {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                fitInsetsTypes = 0
                title = "Lume Universal"
            }
            // Until the first position there is nothing to see.
            arrow.visibility = View.INVISIBLE
            return runCatching { wm.addView(layer, lp) }.onFailure { Log.w(TAG, "no pointer: $it") }.isSuccess
        }

        fun move(x: Float, y: Float) {
            layer.getLocationOnScreen(origin)
            arrow.translationX = x - origin[0]
            arrow.translationY = y - origin[1]
            arrow.visibility = View.VISIBLE
        }

        fun remove() {
            runCatching { wm.removeViewImmediate(layer) }
        }
    }

    private class Arrow(c: Context) : View(c) {
        private val shape = Path().apply {
            // On a 24 grid, the tip at the origin.
            moveTo(1f, 1f); lineTo(1f, 18f); lineTo(5.3f, 14.2f); lineTo(8.1f, 20.6f)
            lineTo(11f, 19.3f); lineTo(8.3f, 13.1f); lineTo(14f, 13.1f); close()
        }
        private val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.BLACK }
        private val rim = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.WHITE
            style = Paint.Style.STROKE
            strokeWidth = 1.6f
            strokeJoin = Paint.Join.ROUND
        }

        override fun onDraw(canvas: Canvas) {
            val s = width / 24f
            canvas.scale(s, s)
            canvas.drawPath(shape, fill)
            canvas.drawPath(shape, rim)
        }
    }

    companion object {
        private const val TAG = "LumePointer"
        /** One wheel step, as Android's own mouse wheel scrolls. */
        private const val STEP_DP = 64f

        @Volatile
        var instance: PointerService? = null
            private set

        /** The system screen where the person turns it on, at this service where Android can. */
        fun settingsIntent(ctx: Context): Intent {
            val me = ComponentName(ctx, PointerService::class.java).flattenToString()
            return Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
                .putExtra(":settings:fragment_args_key", me)
                .putExtra(":settings:show_fragment_args", android.os.Bundle().apply { putString(":settings:fragment_args_key", me) })
        }
    }
}
