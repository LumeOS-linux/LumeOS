package com.lume.connect.remote

import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.GeneralSecurityException
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * What the desktop sends in datagrams beside [UniversalChannel], with keys of their own: a
 * position is the whole way so far, so one that is lost is made good by the next, and a step (a
 * button, a key) comes both ways and is taken once, in order, where it happened. The protocol is
 * in `lume-universal` (`motion.rs`), checked against the same vector.
 *
 * [way] gets how far the pointer is to go, in steps of a mouse too slow to be accelerated, and in
 * how many ms, with what pressed (dx, dy, wheel, pan, ms, buttons); [move] where the pointer is; [step] what else there is.
 * Not for several threads at once.
 */
class UniversalMotion(
    keys: UniversalChannel.Keys,
    private val clock: () -> Long,
    private val way: (Float, Float, Int, Int, Int, Int) -> Unit,
    private val move: (FromDesktop.Pointer) -> Unit,
    private val step: (FromDesktop) -> Unit,
) {
    private val opens = SecretKeySpec(keys.motionDesktop, "AES")
    private val seals = SecretKeySpec(keys.motionDevice, "AES")
    private val cipher = Cipher.getInstance("AES/GCM/NoPadding")

    /** The last datagram; the last position, whichever way it came. */
    private var heard = 0L
    private var newest = 0L
    private var done = 0
    private var answers = 0L
    private var answeredAt = Long.MIN_VALUE / 2

    private var kind = NOWHERE
    /** The way so far is of the whole connection, also past a visit of places on the screen. */
    private var wayX = 0
    private var wayY = 0
    private var atX = 0
    private var atY = 0
    private var wheel = 0
    private var pan = 0
    private var ms = 0

    /** What is pressed, as the last position says. */
    var buttons = 0
        private set

    /** A step as the channel brings it, after its kind. False: it is none. */
    fun byChannel(m: ByteBuffer): Boolean {
        if (m.remaining() < 4 + PLACE) return false
        take(m.order(ByteOrder.LITTLE_ENDIAN))
        return true
    }

    /** A position as the channel brings it, after its kind. */
    fun placeByChannel(m: ByteBuffer) {
        if (m.remaining() != 12 + PLACE) return
        val n = m.order(ByteOrder.BIG_ENDIAN).long
        place(n, m.order(ByteOrder.LITTLE_ENDIAN))
    }

    /**
     * Of several datagrams that came together the newest says all: taken one by one, the mouse
     * would jump. Gives the answer, if one is due.
     */
    fun datagrams(all: List<ByteArray>): ByteArray? {
        for (d in all.filter { it.size > 8 }.sortedByDescending { ByteBuffer.wrap(it).long }) {
            val n = ByteBuffer.wrap(d).long
            if (n <= heard || n >= MAX) continue
            val p = try {
                cipher.init(Cipher.DECRYPT_MODE, opens, GCMParameterSpec(TAG * 8, nonce(n)))
                cipher.updateAAD(d, 0, 8)
                ByteBuffer.wrap(cipher.doFinal(d, 8, d.size - 8)).order(ByteOrder.LITTLE_ENDIAN)
            } catch (e: GeneralSecurityException) {
                continue
            }
            if (p.remaining() < 5 + PLACE) continue
            heard = n
            val had = done
            var count = p.get(4 + PLACE).toInt()
            val steps = p.duplicate().order(ByteOrder.LITTLE_ENDIAN).apply { position(5 + PLACE) }
            while (count-- > 0 && steps.remaining() >= 2) {
                val len = steps.short.toInt() and 0xffff
                if (len < 4 + PLACE || len > steps.remaining()) break
                val one = steps.slice().order(ByteOrder.LITTLE_ENDIAN).apply { limit(len) }
                steps.position(steps.position() + len)
                take(one)
            }
            place(n, p)
            return answer(n, done != had)
        }
        return null
    }

    /** At once when a step was taken; else now and then: the air is everybody's. */
    private fun answer(of: Long, now: Boolean): ByteArray? {
        val t = clock()
        if (!now && t - answeredAt < ANSWER_MS) return null
        answeredAt = t
        val n = ++answers
        val head = ByteBuffer.allocate(8).putLong(n).array()
        val body = ByteBuffer.allocate(12).order(ByteOrder.LITTLE_ENDIAN).putInt(done).order(ByteOrder.BIG_ENDIAN).putLong(of).array()
        cipher.init(Cipher.ENCRYPT_MODE, seals, GCMParameterSpec(TAG * 8, nonce(n)))
        cipher.updateAAD(head)
        return head + cipher.doFinal(body)
    }

    /** `step: i32`, the position it happened at, the message. */
    private fun take(m: ByteBuffer) {
        if (m.int != done + 1) return
        go(m)
        done++
        val message = ByteArray(m.remaining()).also { m.get(it) }
        FromDesktop.decode(message)?.let(step)
    }

    /** `step: i32` it comes after, and the position. Before that step it is of the future. */
    private fun place(n: Long, m: ByteBuffer) {
        if (n <= newest || m.int != done) return
        newest = n
        go(m)
    }

    private fun go(m: ByteBuffer) {
        val now = m.get().toInt()
        buttons = m.get().toInt() and 0xff
        val a = m.int
        val b = m.int
        val w = m.int
        val p = m.int
        val t = m.short.toInt() and 0xffff
        val dw = w - wheel
        val dp = p - pan
        wheel = w
        pan = p
        val took = (t - ms) and 0xffff
        ms = t
        when (now) {
            WAY -> {
                val dx = a - wayX
                val dy = b - wayY
                wayX = a
                wayY = b
                if (dx != 0 || dy != 0 || dw != 0 || dp != 0) way(dx / FINE, dy / FINE, dw, dp, took, buttons)
            }
            PX -> {
                if (kind != PX || a != atX || b != atY || dw != 0 || dp != 0) {
                    move(FromDesktop.Pointer(Float.fromBits(a), Float.fromBits(b), buttons, dw, dp))
                }
                atX = a
                atY = b
            }
        }
        kind = now
    }

    companion object {
        private const val NOWHERE = 0
        private const val WAY = 1
        private const val PX = 2
        private const val PLACE = 20
        private const val FINE = 16f
        private const val TAG = 16
        private const val MAX = 1L shl 32
        private const val ANSWER_MS = 30L

        private fun nonce(n: Long): ByteArray = ByteBuffer.allocate(12).putInt(0).putLong(n).array()

        /** A report of the mouse the desktop made (`hid.rs`), as `hid` reads it. */
        fun mouse(buttons: Int, dx: Int, dy: Int, wheel: Int, pan: Int): ByteArray {
            fun u(v: Int) = v and 0xff
            return ("{\"id\":1,\"command\":\"report\",\"report\":[${u(buttons)},${u(dx)},${u(dx shr 8)},${u(dy)},${u(dy shr 8)}," +
                "${u(wheel)},${u(pan)}]}\n").toByteArray(Charsets.US_ASCII)
        }

        /** One report holds any motion a hand makes; a wheel may need more. */
        fun reports(buttons: Int, dx: Int, dy: Int, wheel: Int, pan: Int): List<ByteArray> {
            val out = ArrayList<ByteArray>(1)
            var x = dx
            var y = dy
            var w = wheel
            var p = pan
            while (x != 0 || y != 0 || w != 0 || p != 0) {
                val a = x.coerceIn(-32767, 32767)
                val b = y.coerceIn(-32767, 32767)
                val c = w.coerceIn(-127, 127)
                val d = p.coerceIn(-127, 127)
                out += mouse(buttons, a, b, c, d)
                x -= a
                y -= b
                w -= c
                p -= d
            }
            return out
        }

        /** No key of it down. */
        val KEYS_UP: ByteArray = "{\"id\":1,\"command\":\"report\",\"report\":[0,0,0,0,0,0,0,0]}\n".toByteArray(Charsets.US_ASCII)
    }
}
