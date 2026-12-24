package com.lume.connect.remote

/**
 * What a real mouse here gets, in the time the hand took and not as the air brought it. Android
 * accelerates by the speed it sees: motion that comes in a lump looks like a throw, and the
 * pointer went almost twice as far as over the cable.
 *
 * A stretch of motion is played over as long as it lasted, its first part at once, so on a good
 * network nothing waits. Behind by much it plays a little faster. A step (a button, a key) goes
 * in its place among them.
 *
 * Any thread may add; one calls [play]. Times are in ns.
 */
internal class Glide(private val clock: () -> Long, private val write: (ByteArray) -> Unit) {
    private class Way(var dx: Int, var dy: Int, var wheel: Int, var pan: Int, val buttons: Int, var ms: Float)

    private class Step(val hold: Int, val run: () -> Unit)

    private val queue = ArrayDeque<Any>()
    private val lock = Object()
    private var free = Long.MIN_VALUE
    private var over = false

    /** The mouse went this far, and took [ms]. */
    fun way(dx: Int, dy: Int, wheel: Int, pan: Int, ms: Int, buttons: Int) = synchronized(lock) {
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
                if (now < free) return free - now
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
        val behind = queue.sumOf { ((it as? Way)?.ms ?: 0f).toDouble() }.toFloat()
        var rate = 1 + (behind - EASY_MS).coerceAtLeast(0f) / CATCH_UP_MS
        // Something waits for it to be over.
        if (queue.size > 1) rate *= 2
        val share = TICK_MS * rate
        val all = w.ms <= share
        val f = if (all) 1f else share / w.ms
        val dx = if (all) w.dx else Math.round(w.dx * f)
        val dy = if (all) w.dy else Math.round(w.dy * f)
        val lines = UniversalMotion.reports(w.buttons, dx, dy, w.wheel, w.pan)
        // At least a moment: two at the same time would be of endless speed.
        free = now + ((if (all) w.ms / rate else TICK_MS).coerceAtLeast(LEAST_MS) * MS).toLong()
        w.dx -= dx
        w.dy -= dy
        w.wheel = 0
        w.pan = 0
        w.ms -= share
        if (all) queue.removeFirst()
        return { lines.forEach(write) }
    }

    companion object {
        private const val MS = 1_000_000L
        private const val TICK_MS = 8f
        private const val LEAST_MS = 1f
        /** So much behind is nothing; and beyond it, each so much more adds its own speed. */
        private const val EASY_MS = 24f
        private const val CATCH_UP_MS = 150f

        private val DURATION = Regex("\"command\":\"delay\",\"duration\":(\\d+)")

        /** How long `hid` waits by itself after [line]. */
        fun holdOf(line: ByteArray): Int =
            DURATION.findAll(String(line, Charsets.US_ASCII)).sumOf { it.groupValues[1].toInt() }
    }
}
