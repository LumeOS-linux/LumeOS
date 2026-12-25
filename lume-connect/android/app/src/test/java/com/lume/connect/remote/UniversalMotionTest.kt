package com.lume.connect.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

class UniversalMotionTest {
    private val keys = UniversalChannel.Keys(ByteArray(32) { 1 }, ByteArray(32) { 2 }, ByteArray(32) { 3 }, ByteArray(32) { 4 })
    private val got = mutableListOf<String>()
    private var now = 0L
    private val app = UniversalMotion(keys, { now }, ::way, ::take, ::take)

    private fun take(m: FromDesktop) {
        got += when (m) {
            is FromDesktop.HidLine -> String(m.line).trim().substringAfter("\"report\":").removeSuffix("}")
            else -> m.toString()
        }
    }

    private fun way(dx: Float, dy: Float, wheel: Int, pan: Int, ms: Int, buttons: Int) {
        got += "${dx.toInt()} ${dy.toInt()} $wheel $pan in $ms, $buttons"
    }

    private fun taken() = got.toList().also { got.clear() }

    private fun place(kind: Int, buttons: Int, a: Int, b: Int, wheel: Int = 0, pan: Int = 0, ms: Int = 0): ByteArray =
        ByteBuffer.allocate(20).order(ByteOrder.LITTLE_ENDIAN).put(kind.toByte()).put(buttons.toByte())
            .putInt(if (kind == 1) a * 16 else a).putInt(if (kind == 1) b * 16 else b).putInt(wheel).putInt(pan).putShort(ms.toShort()).array()

    private fun int(v: Int): ByteArray = ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(v).array()

    private fun long(v: Long): ByteArray = ByteBuffer.allocate(8).putLong(v).array()

    private fun crypt(mode: Int, key: ByteArray, n: Long, b: ByteArray): ByteArray = Cipher.getInstance("AES/GCM/NoPadding").run {
        init(mode, SecretKeySpec(key, "AES"), GCMParameterSpec(128, ByteBuffer.allocate(12).putInt(0).putLong(n).array()))
        updateAAD(long(n))
        doFinal(b)
    }

    private fun datagram(n: Long, step: Int, place: ByteArray, vararg steps: ByteArray): ByteArray {
        var b = int(step) + place + byteArrayOf(steps.size.toByte())
        steps.forEach { b += byteArrayOf(it.size.toByte(), 0) + it }
        return long(n) + crypt(Cipher.ENCRYPT_MODE, keys.motionDesktop, n, b)
    }

    /** `motion.rs` made it. */
    @Test
    fun aDatagramOfTheDesktopsIsReadAndAnswered() {
        val d = ("000000000000000137fdbdbbe4eb3c7f33de7d4ed7ccbdc452024bc97ca3d5afc26157c393c0c71c1e74f9c87ca793f743a008f3" +
            "311bd8a2f1adc6cb6ed38f2c9523fda28f217cdf49c00110538487df").chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        val a = app.datagrams(listOf(d))
        assertEquals(listOf("300 -2 -1 0 in 4, 0", "b1", "1 1 0 2 in 4, 1"), taken())
        assertEquals(1, app.buttons)
        val p = ByteBuffer.wrap(crypt(Cipher.DECRYPT_MODE, keys.motionDevice, 1, a!!.copyOfRange(8, a.size)))
        assertEquals(1, p.order(ByteOrder.LITTLE_ENDIAN).int)
        assertEquals(1L, p.order(ByteOrder.BIG_ENDIAN).long)
        assertNull("again", app.datagrams(listOf(d)))
        assertEquals(emptyList<String>(), taken())
    }

    @Test
    fun ofSeveralAtOnceTheNewestSaysAllAndALateOneNothing() {
        val all = (1..5).map { datagram(it.toLong(), 0, place(1, 0, it * 10, 0, ms = 65530 + it * 8)) }
        assertNotNull(app.datagrams(listOf(all[1], all[3], all[2])))
        assertEquals(listOf("40 0 0 0 in 26, 0"), taken())
        assertNull(app.datagrams(listOf(all[0])))
        val bad = all[4].copyOf().also { it[12] = (it[12].toInt() xor 1).toByte() }
        assertNull(app.datagrams(listOf(bad)))
        assertEquals(emptyList<String>(), taken())
        now = 10
        assertNull("not that often", app.datagrams(listOf(all[4])))
        assertEquals(listOf("10 0 0 0 in 8, 0"), taken())
    }

    @Test
    fun aStepIsTakenOnceWhichEverWayItCameAndMotionWaitsForIt() {
        val press = int(1) + place(1, 0, 100, 0) + byteArrayOf(7, 0) + "press\n".toByteArray()
        // Of after a step that is not here yet.
        app.datagrams(listOf(datagram(1, 1, place(1, 1, 107, 0))))
        assertEquals(emptyList<String>(), taken())
        app.datagrams(listOf(datagram(2, 1, place(1, 1, 107, 0), press)))
        assertEquals(listOf("100 0 0 0 in 0, 0", "press", "7 0 0 0 in 0, 1"), taken())
        app.byChannel(ByteBuffer.wrap(press))
        assertEquals(emptyList<String>(), taken())
        // By the channel, older than what the datagrams said.
        app.placeByChannel(ByteBuffer.wrap(long(1) + int(1) + place(1, 1, 50, 0)))
        assertEquals(emptyList<String>(), taken())
        app.placeByChannel(ByteBuffer.wrap(long(3) + int(1) + place(1, 1, 108, 0, wheel = -200)))
        assertEquals(listOf("1 0 -200 0 in 0, 1"), taken())
    }

    @Test
    fun aPlaceOnTheScreenIsAPointer() {
        fun at(x: Float) = place(2, 0, x.toRawBits(), 5f.toRawBits())
        app.datagrams(listOf(datagram(1, 0, at(3f))))
        app.datagrams(listOf(datagram(2, 0, at(3f))))
        app.datagrams(listOf(datagram(3, 0, at(4f))))
        assertEquals(listOf(FromDesktop.Pointer(3f, 5f, 0, 0, 0), FromDesktop.Pointer(4f, 5f, 0, 0, 0)).map { "$it" }, taken())
    }

    /** Shizuku went and came back on one connection: the way before it is not gone again. */
    @Test
    fun theWayGoesOnFromWhereItWasPastAVisitOnTheScreen() {
        app.datagrams(listOf(datagram(1, 0, place(1, 0, 100, 40))))
        app.datagrams(listOf(datagram(2, 0, place(2, 0, 3f.toRawBits(), 5f.toRawBits()))))
        app.datagrams(listOf(datagram(3, 0, place(1, 0, 107, 40))))
        app.datagrams(listOf(datagram(4, 0, place(2, 0, 3f.toRawBits(), 5f.toRawBits()))))
        val at = FromDesktop.Pointer(3f, 5f, 0, 0, 0).toString()
        assertEquals(listOf("100 40 0 0 in 0, 0", at, "7 0 0 0 in 0, 0", at), taken())
    }
}
