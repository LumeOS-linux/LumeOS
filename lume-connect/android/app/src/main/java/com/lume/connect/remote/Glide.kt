package com.lume.connect.remote

/**
 * What a real mouse here gets of the way the pointer is to go ([UniversalMotion]), at about the
 * pace of the hand: what the air brought in a lump is a short glide, and no jump. It is never far
 * behind: the more there is, the faster it plays, and [accel] sees to it that the way is the same
 * at any speed. A step (a button, a key) goes in its place among the motion.
 *
 * Any thread may add; one calls [play]. Times are in ns.
 */
internal class Glide(private val clock: () -> Long, val accel: Ballistics, private val write: (ByteArray) -> Unit) {
    private class Way(var dx: Float, var dy: Float, var wheel: Int, var pan: Int, val buttons: Int, var ms: Float)

    private class Step(val hold: Int, val run: () -> Unit)

    private val queue = ArrayDeque<Any>()
    private val lock = Object()
    /** Nothing before it; and when the motion so far is over, at its pace. */
    private var free = Long.MIN_VALUE
    private var due = Long.MIN_VALUE / 2
    private var over = false

    /** So far, and the hand took [ms]. */
    fun way(dx: Float, dy: Float, wheel: Int, pan: Int, ms: Int, buttons: Int) = synchronized(lock) {
        val last = queue.lastOrNull() as? Way
        if (last != null && last.buttons == buttons) {
            last.dx += dx
            last.dy += dy
            last.wheel += wheel
            last.pan += pan
            last.ms += ms
        } else {
            queue += Way(dx, dy, wheel, pan, buttons, ms.toFloat())
        }
        lock.notify()
    }

    /** [run] in its turn, and nothing for [hold] ms after it: the mouse takes nothing meanwhile. */
    fun step(hold: Int = 0, run: () -> Unit) = synchronized(lock) {
        queue += Step(hold, run)
        lock.notify()
    }

    /** Whatever waits is dropped, and [run] ends. */
    fun close() = synchronized(lock) {
        over = true
        queue.clear()
        lock.notify()
    }

    fun run() {
        while (true) {
            val wait = play()
            synchronized(lock) {
                if (over) return
                if (wait == null) {
                    if (queue.isEmpty()) lock.wait()
                } else if (wait > 0) {
                    lock.wait(wait / 1_000_000, (wait % 1_000_000).toInt())
                }
            }
        }
    }

    /** What is due now. Gives how long until there is more, null if nothing waits. */
    fun play(): Long? {
        while (true) {
            val now = clock()
            val out: () -> Unit = synchronized(lock) {
                val next = queue.firstOrNull() ?: return null
                // A little early is no matter: the pace is kept, and nothing piles up.
                val from = if (next is Way) maxOf(free, due - EARLY_MS * MS) else free
                if (now < from) return from - now
                when (next) {
                    is Step -> {
                        queue.removeFirst()
                        if (next.hold > 0) free = now + (next.hold + 1) * MS
                        next.run
                    }
                    is Way -> part(next, now)
                    else -> error("neither")
                }
            }
            out()
        }
    }

    private fun part(w: Way, now: Long): () -> Unit {
        val waits = queue.sumOf { ((it as? Way)?.ms ?: 0f).toDouble() }.toFloat()
        var rate = 1 + (waits - TICK_MS).coerceAtLeast(0f) / CATCH_UP_MS
        // Something waits for it to be over.
        if (queue.size > 1) rate *= 2
        val share = TICK_MS * rate
        val all = w.ms <= share
        val f = if (all) 1f else share / w.ms
        val (x, y) = w.dx * f to w.dy * f
        val (dx, dy) = accel.give(now, x, y)
        val lines = UniversalMotion.reports(w.buttons, dx, dy, w.wheel, w.pan)
        due = maxOf(due, now) + ((if (all) w.ms / rate else TICK_MS) * MS).toLong()
        // The closer two are, the less is known of the speed Android will see: `hid` takes its
        // moment too. Of a lump they are as far apart as a frame.
        free = now + (if (waits > TICK_MS) TICK_MS.toLong() else LEAST_MS) * MS
        w.dx -= x
        w.dy -= y
        w.wheel = 0
        w.pan = 0
        w.ms -= share
        if (all) queue.removeFirst()
        return { lines.forEach(write) }
    }

    companion object {
        private const val MS = 1_000_000L
        private const val TICK_MS = 8f
        private const val EARLY_MS = 6L
        private const val LEAST_MS = 3L
        /** Each so much that waits adds its own speed. */
        private const val CATCH_UP_MS = 25f

        private val DURATION = Regex("\"command\":\"delay\",\"duration\":(\\d+)")

        /** How long `hid` waits by itself after [line]. */
        fun holdOf(line: ByteArray): Int =
            DURATION.findAll(String(line, Charsets.US_ASCII)).sumOf { it.groupValues[1].toInt() }
    }
}
