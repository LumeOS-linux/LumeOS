package com.lume.connect.sidecar

import android.graphics.RectF
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.MotionEvent
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlin.math.sin

enum class SidecarInputMode(val label: String) {
    /** True 10-finger Wayland/uinput multitouch + native S-Pen/stylus with palm rejection. */
    NATIVE_TOUCH("Touch"),
    /** Artemis-inspired Natural Trackpad (acceleration, 1-tap click, 2-finger right-click/scroll) + native S-Pen. */
    TRACKPAD("Trackpad"),
    /** Direct absolute mouse click where you touch (handy for legacy XWayland apps). */
    DIRECT_MOUSE("Mouse"),
}

/**
 * Translates Android `MotionEvent` (touch + hover + S-Pen/stylus) into compact binary
 * packets for `lume-sidecar`.
 *
 * Improvements inspired by Artemis + Apple Sidecar:
 * - **Always-on native Stylus/S-Pen** (pressure, X/Y tilt, hover, barrel buttons, eraser)
 *   even when fingers are in Trackpad mode.
 * - **Automatic Palm Rejection**: ignores finger contacts while stylus is in proximity
 *   or within 180 ms of stylus lift.
 * - **Letterbox-accurate coordinate mapping**: maps normalized `0..65535` strictly against
 *   the active video viewport rectangle so touch/pen never drifts on mismatched aspect ratios.
 * - **3-finger horizontal swipe** in Native Touch mode dispatches Hyprland workspace switching.
 */
class SidecarInputController(
    private val sendTouch: (List<SidecarProtocol.TouchPointPacket>) -> Unit,
    private val sendStylus: (SidecarProtocol.StylusPacket) -> Unit,
    private val sendPointer: (kind: Byte, button: Byte, x: Int, y: Int, sx: Int, sy: Int) -> Unit,
    private val sendGesture: (String) -> Unit
) {
    @Volatile
    var mode: SidecarInputMode = SidecarInputMode.NATIVE_TOUCH

    @Volatile
    var palmRejectionEnabled: Boolean = true

    @Volatile
    var trackpadSensitivity: Float = 1.35f

    /** Video content rectangle inside the view (updated when Surface size or video aspect changes). */
    @Volatile
    var videoRect: RectF = RectF(0f, 0f, 1f, 1f)

    // Palm rejection state
    private var stylusActiveUntilMs: Long = 0L

    // Pen proximity. Android ends the hover with ACTION_HOVER_EXIT right before the pen touches
    // down, and a pen lifted quickly out of range sends ACTION_UP and no hover at all. The desktop
    // must see neither as the pen leaving and coming back, nor keep a pen that left as near: the
    // leave waits a moment for what follows, and an UP without hover after it is a leave too.
    private val main = Handler(Looper.getMainLooper())
    private var penNear = false
    private var lastStylus: SidecarProtocol.StylusPacket? = null
    private val penLeave = Runnable { sendPenLeave() }

    // Slot allocator for multi-finger touch (pointerId -> slot 0..9)
    private val pointerSlots = HashMap<Int, Int>()

    // 3-finger swipe detection
    private var threeFingerStartX = 0f
    private var threeFingerTriggered = false

    // Trackpad gesture state
    private var tpLastX = 0f
    private var tpLastY = 0f
    private var tpDownMs = 0L
    private var tpMoved = false
    private var tpMaxPointers = 0
    private var tpDragging = false
    private var tpLastTapUpMs = 0L
    private var tpScrollAccumX = 0f
    private var tpScrollAccumY = 0f

    // Direct mouse state
    private var dmDownX = 0f
    private var dmDownY = 0f
    private var dmDownMs = 0L

    /** Whether [event] is a pen or its eraser hovering, as [onHoverEvent] takes it. */
    fun isStylusHover(event: MotionEvent): Boolean {
        val tool = event.getToolType(0)
        if (tool != MotionEvent.TOOL_TYPE_STYLUS && tool != MotionEvent.TOOL_TYPE_ERASER) {
            return false
        }
        return when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER,
            MotionEvent.ACTION_HOVER_MOVE,
            MotionEvent.ACTION_HOVER_EXIT -> true
            else -> false
        }
    }

    fun onHoverEvent(event: MotionEvent): Boolean {
        if (!isStylusHover(event)) {
            return false
        }
        if (event.actionMasked == MotionEvent.ACTION_HOVER_EXIT) {
            stylusActiveUntilMs = SystemClock.uptimeMillis() + 180L
            // Maybe the pen is touching down: the leave waits for that.
            main.removeCallbacks(penLeave)
            main.postDelayed(penLeave, HOVER_EXIT_GRACE_MS)
            return true
        }
        stylusActiveUntilMs = SystemClock.uptimeMillis() + 500L
        main.removeCallbacks(penLeave)
        emitStylus(event, 0, SidecarProtocol.STYLUS_HOVER_MOVE)
        return true
    }

    /** The pen hovers somewhere else than the desktop (a control of the app): it left that. */
    fun penLeft() {
        sendPenLeave()
    }

    private fun sendPenLeave() {
        main.removeCallbacks(penLeave)
        if (!penNear) return
        penNear = false
        val last = lastStylus ?: return
        sendStylus(
            last.copy(
                action = SidecarProtocol.STYLUS_HOVER_EXIT,
                buttons = 0,
                pressure = 0,
                distance = 0
            )
        )
    }

    fun onTouchEvent(event: MotionEvent): Boolean {
        // 1. Always intercept active stylus / eraser with full fidelity.
        for (i in 0 until event.pointerCount) {
            val tool = event.getToolType(i)
            if (tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER) {
                return handleStylusTouch(event, i)
            }
        }

        // 2. Palm rejection while resting hand with S-Pen nearby. The desktop dropped the fingers
        // that were down when the pen came (see `emitStylus`); the ones lifted now free their slot.
        if (palmRejectionEnabled && SystemClock.uptimeMillis() < stylusActiveUntilMs) {
            forgetLiftedFingers(event)
            return true
        }

        // 3. Dispatch finger input according to active input mode.
        return when (mode) {
            SidecarInputMode.NATIVE_TOUCH -> handleNativeTouch(event)
            SidecarInputMode.TRACKPAD -> handleTrackpad(event)
            SidecarInputMode.DIRECT_MOUSE -> handleDirectMouse(event)
        }
    }

    private fun handleStylusTouch(event: MotionEvent, index: Int): Boolean {
        // A finger (a palm) next to the pen going down or up is not the pen's tip.
        val mine = event.actionIndex == index
        val action = when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> SidecarProtocol.STYLUS_DOWN
            MotionEvent.ACTION_POINTER_DOWN ->
                if (mine) SidecarProtocol.STYLUS_DOWN else SidecarProtocol.STYLUS_MOVE
            MotionEvent.ACTION_MOVE -> SidecarProtocol.STYLUS_MOVE
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> SidecarProtocol.STYLUS_UP
            MotionEvent.ACTION_POINTER_UP ->
                if (mine) SidecarProtocol.STYLUS_UP else SidecarProtocol.STYLUS_MOVE
            else -> return true
        }
        main.removeCallbacks(penLeave)
        if (action == SidecarProtocol.STYLUS_UP) {
            stylusActiveUntilMs = SystemClock.uptimeMillis() + 180L
            emitStylus(event, index, action)
            // Still near, it hovers right away; if no hover comes, it left with the lift.
            main.postDelayed(penLeave, LIFT_WITHOUT_HOVER_MS)
            return true
        }
        stylusActiveUntilMs = SystemClock.uptimeMillis() + 500L
        // The history of a move goes too: a stroke follows the pen, not one point a frame.
        if (action == SidecarProtocol.STYLUS_MOVE) {
            for (h in 0 until event.historySize) {
                emitStylus(event, index, action, h)
            }
        }
        emitStylus(event, index, action)
        return true
    }

    /** Sends where the pen is now, or its [historyPos]-th earlier sample of this move. */
    private fun emitStylus(event: MotionEvent, index: Int, action: Byte, historyPos: Int = -1) {
        fun axis(a: Int): Float =
            if (historyPos < 0) event.getAxisValue(a, index) else event.getHistoricalAxisValue(a, index, historyPos)
        val (nx, ny) = toNormalized(axis(MotionEvent.AXIS_X), axis(MotionEvent.AXIS_Y))
        val tool = if (event.getToolType(index) == MotionEvent.TOOL_TYPE_ERASER) {
            SidecarProtocol.TOOL_ERASER
        } else {
            SidecarProtocol.TOOL_PEN
        }
        val pressure = if (action == SidecarProtocol.STYLUS_DOWN || action == SidecarProtocol.STYLUS_MOVE) {
            (axis(MotionEvent.AXIS_PRESSURE).coerceIn(0f, 1f) * 4095f).roundToInt()
        } else {
            0
        }

        // Convert Android polar tilt (radians from vertical) + orientation into Linux ABS_TILT_X/Y degrees.
        val tiltRad = axis(MotionEvent.AXIS_TILT).toDouble()
        val orientRad = axis(MotionEvent.AXIS_ORIENTATION).toDouble()
        val tiltDeg = tiltRad * (180.0 / PI)
        val tiltX = (sin(orientRad) * tiltDeg).roundToInt().coerceIn(-90, 90)
        val tiltY = (-cos(orientRad) * tiltDeg).roundToInt().coerceIn(-90, 90)

        val dist = (axis(MotionEvent.AXIS_DISTANCE).coerceIn(0f, 1f) * 1024f).roundToInt()
        var buttons = 0
        if ((event.buttonState and MotionEvent.BUTTON_STYLUS_PRIMARY) != 0) buttons = buttons or 0x01
        if ((event.buttonState and MotionEvent.BUTTON_STYLUS_SECONDARY) != 0) buttons = buttons or 0x02

        val packet = SidecarProtocol.StylusPacket(
            action = action,
            tool = tool,
            buttons = buttons.toByte(),
            xNorm = nx,
            yNorm = ny,
            pressure = pressure,
            tiltX = tiltX,
            tiltY = tiltY,
            distance = dist
        )
        lastStylus = packet
        if (!penNear) {
            // The desktop takes the fingers that are down as the hand holding the pen, and drops
            // them: they come back as new ones, if they stay after it.
            pointerSlots.clear()
        }
        penNear = true
        sendStylus(packet)
    }

    private fun handleNativeTouch(event: MotionEvent): Boolean {
        val masked = event.actionMasked
        val actionIdx = event.actionIndex

        // Detect 3-finger horizontal swipe for Hyprland workspace switch.
        if (event.pointerCount == 3) {
            val avgX = (event.getX(0) + event.getX(1) + event.getX(2)) / 3f
            if (masked == MotionEvent.ACTION_POINTER_DOWN) {
                threeFingerStartX = avgX
                threeFingerTriggered = false
            } else if (masked == MotionEvent.ACTION_MOVE && !threeFingerTriggered) {
                val dx = avgX - threeFingerStartX
                if (abs(dx) > videoRect.width() * 0.14f) {
                    threeFingerTriggered = true
                    sendGesture(if (dx > 0) "workspace_prev" else "workspace_next")
                    // Cancel active touch contacts cleanly so underlying app doesn't drag.
                    val cancels = pointerSlots.entries.map { (pid, slot) ->
                        SidecarProtocol.TouchPointPacket(slot, SidecarProtocol.TOUCH_CANCEL, 0, 0, 0, 0, pid + 1)
                    }
                    pointerSlots.clear()
                    if (cancels.isNotEmpty()) sendTouch(cancels)
                    return true
                }
            }
        }
        if (threeFingerTriggered) {
            if (masked == MotionEvent.ACTION_UP || masked == MotionEvent.ACTION_CANCEL) {
                threeFingerTriggered = false
            }
            return true
        }

        val packets = ArrayList<SidecarProtocol.TouchPointPacket>(event.pointerCount)
        for (i in 0 until event.pointerCount) {
            val pid = event.getPointerId(i)
            val isActionPtr = (i == actionIdx)
            val touchAction = when (masked) {
                MotionEvent.ACTION_DOWN -> SidecarProtocol.TOUCH_DOWN
                MotionEvent.ACTION_POINTER_DOWN -> if (isActionPtr) SidecarProtocol.TOUCH_DOWN else SidecarProtocol.TOUCH_MOVE
                MotionEvent.ACTION_MOVE -> SidecarProtocol.TOUCH_MOVE
                MotionEvent.ACTION_UP -> SidecarProtocol.TOUCH_UP
                MotionEvent.ACTION_POINTER_UP -> if (isActionPtr) SidecarProtocol.TOUCH_UP else SidecarProtocol.TOUCH_MOVE
                MotionEvent.ACTION_CANCEL -> SidecarProtocol.TOUCH_CANCEL
                else -> continue
            }

            val slot = when (touchAction) {
                SidecarProtocol.TOUCH_DOWN -> allocateSlot(pid) ?: continue
                else -> pointerSlots[pid] ?: allocateSlot(pid) ?: continue
            }
            val (nx, ny) = toNormalized(event.getX(i), event.getY(i))
            val pressure = (event.getPressure(i).coerceIn(0f, 1f) * 4095f).roundToInt()
            val major = event.getTouchMajor(i).roundToInt().coerceIn(1, 255)
            packets.add(
                SidecarProtocol.TouchPointPacket(
                    slot = slot,
                    action = touchAction,
                    xNorm = nx,
                    yNorm = ny,
                    pressure = pressure,
                    major = major,
                    trackingId = pid + 1
                )
            )
            if (touchAction == SidecarProtocol.TOUCH_UP || touchAction == SidecarProtocol.TOUCH_CANCEL) {
                pointerSlots.remove(pid)
            }
        }
        if (packets.isNotEmpty()) {
            sendTouch(packets)
        }
        return true
    }

    private fun handleTrackpad(event: MotionEvent): Boolean {
        val now = SystemClock.uptimeMillis()
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                tpLastX = event.x
                tpLastY = event.y
                tpDownMs = now
                tpMoved = false
                tpMaxPointers = 1
                tpScrollAccumX = 0f
                tpScrollAccumY = 0f
                // Double-tap-and-hold initiates drag (just like macOS/Artemis trackpad).
                if (now - tpLastTapUpMs < 240L) {
                    tpDragging = true
                    sendPointer(SidecarProtocol.PTR_BUTTON_DOWN, SidecarProtocol.BTN_LEFT, 0, 0, 0, 0)
                }
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                tpMaxPointers = maxOf(tpMaxPointers, event.pointerCount)
                if (event.pointerCount == 2) {
                    tpLastX = (event.getX(0) + event.getX(1)) * 0.5f
                    tpLastY = (event.getY(0) + event.getY(1)) * 0.5f
                }
            }
            MotionEvent.ACTION_MOVE -> {
                if (event.pointerCount == 1 && tpMaxPointers == 1) {
                    val dx = event.x - tpLastX
                    val dy = event.y - tpLastY
                    tpLastX = event.x
                    tpLastY = event.y
                    val speed = hypot(dx.toDouble(), dy.toDouble()).toFloat()
                    if (speed > 2.0f) tpMoved = true
                    // Subtle Artemis-inspired velocity curve: precise when slow, fast across 4K/ultrawide.
                    val accel = (1.0f + (speed / 28f).coerceAtMost(2.2f)) * trackpadSensitivity
                    val outX = (dx * accel).roundToInt()
                    val outY = (dy * accel).roundToInt()
                    if (outX != 0 || outY != 0) {
                        sendPointer(SidecarProtocol.PTR_REL_MOVE, 0, outX, outY, 0, 0)
                    }
                } else if (event.pointerCount == 2) {
                    val cx = (event.getX(0) + event.getX(1)) * 0.5f
                    val cy = (event.getY(0) + event.getY(1)) * 0.5f
                    val dx = cx - tpLastX
                    val dy = cy - tpLastY
                    tpLastX = cx
                    tpLastY = cy
                    if (abs(dx) > 2f || abs(dy) > 2f) tpMoved = true
                    tpScrollAccumX += dx * 2.2f
                    tpScrollAccumY += dy * 2.2f
                    val sx = tpScrollAccumX.toInt()
                    val sy = tpScrollAccumY.toInt()
                    if (sx != 0 || sy != 0) {
                        tpScrollAccumX -= sx
                        tpScrollAccumY -= sy
                        sendPointer(SidecarProtocol.PTR_SCROLL, 0, 0, 0, -sx, sy)
                    }
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (tpDragging) {
                    tpDragging = false
                    sendPointer(SidecarProtocol.PTR_BUTTON_UP, SidecarProtocol.BTN_LEFT, 0, 0, 0, 0)
                } else if (!tpMoved && (now - tpDownMs) < 260L) {
                    if (tpMaxPointers == 1) {
                        tpLastTapUpMs = now
                        sendPointer(SidecarProtocol.PTR_BUTTON_DOWN, SidecarProtocol.BTN_LEFT, 0, 0, 0, 0)
                        sendPointer(SidecarProtocol.PTR_BUTTON_UP, SidecarProtocol.BTN_LEFT, 0, 0, 0, 0)
                    } else if (tpMaxPointers == 2) {
                        sendPointer(SidecarProtocol.PTR_BUTTON_DOWN, SidecarProtocol.BTN_RIGHT, 0, 0, 0, 0)
                        sendPointer(SidecarProtocol.PTR_BUTTON_UP, SidecarProtocol.BTN_RIGHT, 0, 0, 0, 0)
                    }
                }
                tpMaxPointers = 0
            }
        }
        return true
    }

    private fun handleDirectMouse(event: MotionEvent): Boolean {
        val (nx, ny) = toNormalized(event.x, event.y)
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                dmDownX = event.x
                dmDownY = event.y
                dmDownMs = SystemClock.uptimeMillis()
                sendPointer(SidecarProtocol.PTR_ABS_MOVE, 0, nx.toShort().toInt(), ny.toShort().toInt(), 0, 0)
                sendPointer(SidecarProtocol.PTR_BUTTON_DOWN, SidecarProtocol.BTN_LEFT, 0, 0, 0, 0)
            }
            MotionEvent.ACTION_MOVE -> {
                sendPointer(SidecarProtocol.PTR_ABS_MOVE, 0, nx.toShort().toInt(), ny.toShort().toInt(), 0, 0)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                val held = SystemClock.uptimeMillis() - dmDownMs
                val moved = hypot((event.x - dmDownX).toDouble(), (event.y - dmDownY).toDouble())
                sendPointer(SidecarProtocol.PTR_BUTTON_UP, SidecarProtocol.BTN_LEFT, 0, 0, 0, 0)
                // Long press without drag emits right-click.
                if (held > 520L && moved < 18.0) {
                    sendPointer(SidecarProtocol.PTR_BUTTON_DOWN, SidecarProtocol.BTN_RIGHT, 0, 0, 0, 0)
                    sendPointer(SidecarProtocol.PTR_BUTTON_UP, SidecarProtocol.BTN_RIGHT, 0, 0, 0, 0)
                }
            }
        }
        return true
    }

    /** The fingers of [event] that go up or are cancelled don't hold a slot anymore. */
    private fun forgetLiftedFingers(event: MotionEvent) {
        when (event.actionMasked) {
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> pointerSlots.clear()
            MotionEvent.ACTION_POINTER_UP -> pointerSlots.remove(event.getPointerId(event.actionIndex))
        }
    }

    private fun allocateSlot(pointerId: Int): Int? {
        pointerSlots[pointerId]?.let { return it }
        val used = pointerSlots.values
        for (slot in 0 until 10) {
            if (slot !in used) {
                pointerSlots[pointerId] = slot
                return slot
            }
        }
        return null
    }

    /**
     * The activity is going away: a pen that was near leaves with it, and fingers still down are
     * cancelled, so nothing stays pressed on the desktop (Android may not send their UP/CANCEL to
     * a view that is going away).
     */
    fun release() {
        sendPenLeave()
        val cancels = pointerSlots.entries.map { (pid, slot) ->
            SidecarProtocol.TouchPointPacket(slot, SidecarProtocol.TOUCH_CANCEL, 0, 0, 0, 0, pid + 1)
        }
        pointerSlots.clear()
        if (cancels.isNotEmpty()) sendTouch(cancels)
        main.removeCallbacksAndMessages(null)
    }

    private fun toNormalized(x: Float, y: Float): Pair<Int, Int> {
        val r = videoRect
        val w = r.width().coerceAtLeast(1f)
        val h = r.height().coerceAtLeast(1f)
        val nx = (((x - r.left) / w).coerceIn(0f, 1f) * 65535f).roundToInt()
        val ny = (((y - r.top) / h).coerceIn(0f, 1f) * 65535f).roundToInt()
        return nx to ny
    }

    private companion object {
        /**
         * Android sends HOVER_EXIT just before the pen touches down: that is not a leave. The
         * DOWN may come some frames later on a busy device, so the wait is generous; a real leave
         * is only this much later.
         */
        const val HOVER_EXIT_GRACE_MS = 150L
        /** After a lift, a pen still near hovers within this; if not, it left. */
        const val LIFT_WITHOUT_HOVER_MS = 250L
    }
}
