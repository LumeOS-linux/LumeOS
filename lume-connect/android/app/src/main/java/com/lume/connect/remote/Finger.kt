package com.lume.connect.remote

/**
 * The one finger the accessibility service has on the screen, from what the mouse does. Android
 * takes a gesture in pieces ([Piece]): the next piece goes only once the last is [done], and a
 * piece that is not [Piece.last] leaves the finger down where it ended. A touch of the person's
 * own hand cancels it ([cancelled]); then nothing happens until the button comes up.
 *
 * After a touch the next one waits [REST_MS]: a button of Android's still shows the last one for
 * 64 ms, and one that begins meanwhile is lost on it. The end of a touch gets there later than
 * its start, so two quick clicks come closer together than the mouse made them.
 */
class Finger(
    /** Milliseconds. */
    private val clock: () -> Long,
    /** Does it after so many of them, on the same thread. */
    private val later: (Long, () -> Unit) -> Unit,
    private val send: (Piece) -> Unit,
) {
    /** A straight move in [ms]; [first] puts the finger down at the start. */
    data class Piece(
        val x0: Float, val y0: Float, val x1: Float, val y1: Float,
        val ms: Long, val first: Boolean, val last: Boolean,
    )

    private var at = 0f to 0f
    private var want = 0f to 0f
    /** The finger is on the screen, by a piece sent. */
    private var down = false
    private var busy = false
    private var pressed = false
    private var ignoring = false
    /** A press that came and went while the last gesture was still ending: where. */
    private val taps = ArrayDeque<Pair<Float, Float>>()
    /** What goes up now is a touch, and none begins before [rested]. */
    private var touching = false
    private var rested = 0L
    /** Wheel px still to scroll, and where. */
    private var scroll = 0f to 0f
    private var scrolling = false

    fun move(x: Float, y: Float) {
        want = x to y
        if (pressed) pump()
    }

    fun press(x: Float, y: Float) {
        want = x to y
        pressed = true
        ignoring = false
        if (down || busy) {
            taps.addLast(want)
        } else {
            if (clock() < rested) taps.addLast(want)
            pump()
        }
    }

    fun release(x: Float, y: Float) {
        want = x to y
        pressed = false
        pump()
    }

    /** The wheel, in px of content ([dy] positive: the finger goes down). Not under a press. */
    fun wheel(x: Float, y: Float, dx: Float, dy: Float) {
        if (pressed) return
        want = x to y
        scroll = scroll.first + dx to scroll.second + dy
        pump()
    }

    /** The visit is over: the finger comes up. */
    fun lift() {
        pressed = false
        taps.clear()
        scroll = 0f to 0f
        pump()
    }

    fun done() {
        busy = false
        if (touching && !down) {
            touching = false
            rested = clock() + REST_MS
        }
        pump()
    }

    fun cancelled() {
        busy = false
        down = false
        touching = false
        scrolling = false
        scroll = 0f to 0f
        taps.clear()
        ignoring = pressed
    }

    private fun piece(to: Pair<Float, Float>, ms: Long, last: Boolean) {
        val first = !down
        val from = at
        busy = true
        down = !last
        at = to
        send(Piece(from.first, from.second, to.first, to.second, ms, first, last))
    }

    private fun pump() {
        if (busy) return
        if (scrolling) {
            if (scroll != 0f to 0f && !pressed) {
                val to = at.first + scroll.first to at.second + scroll.second
                scroll = 0f to 0f
                piece(to, SCROLL_MS, last = false)
            } else {
                // It stands still before it goes up: a wheel step is no fling. The last px is
                // what tells: some Androids look at the pause only when a move ends it.
                scrolling = false
                piece(at.first to at.second + 1f, HOLD_MS, last = true)
            }
            return
        }
        if (down) {
            when {
                // A press after this one: this one ends where it was let go.
                !pressed || taps.isNotEmpty() -> piece(want.takeIf { taps.isEmpty() } ?: at, STEP_MS, last = true)
                at != want -> piece(want, STEP_MS, last = false)
            }
            return
        }
        val wait = rested - clock()
        if (taps.isNotEmpty() && wait > 0) {
            later(wait, ::pump)
            return
        }
        taps.removeFirstOrNull()?.let {
            at = it
            touching = true
            // Still held: it goes on as a press. Otherwise it was a tap.
            piece(it, STEP_MS, last = !pressed || taps.isNotEmpty())
            return
        }
        if (pressed) {
            if (!ignoring) {
                at = want
                touching = true
                piece(want, STEP_MS, last = false)
            }
        } else if (scroll != 0f to 0f) {
            scrolling = true
            at = want
            piece(want, 1, last = false)
        }
    }

    companion object {
        /** One frame at 120 Hz: a drag follows the pointer frame by frame. */
        const val STEP_MS = 8L
        const val REST_MS = 110L
        const val SCROLL_MS = 60L
        /** Android takes 40 ms without a move for a stop: twice that, whatever the frames add. */
        const val HOLD_MS = 80L
    }
}
