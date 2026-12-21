package com.lume.connect.sidecar

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.io.IOException

class SidecarCipherTest {
    private val sn = "11".repeat(32)
    private val cn = "22".repeat(32)

    private fun unhex(s: String) = ByteArray(s.length / 2) { s.substring(2 * it, 2 * it + 2).toInt(16).toByte() }

    private fun reader(key: ByteArray, bytes: ByteArray) = SidecarCipher.Reader(key, 64) to DataInputStream(ByteArrayInputStream(bytes))

    @Test
    fun hkdfIsTheOneOfRfc5869() {
        val okm = SidecarCipher.hkdfSha256(
            unhex("000102030405060708090a0b0c"),
            unhex("0b".repeat(22)),
            unhex("f0f1f2f3f4f5f6f7f8f9"),
            42
        )
        assertEquals(
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865",
            SidecarAuth.hex(okm)
        )
    }

    /** The same vector is in lume-sidecar's crypt.rs: both sides draw the same keys and records. */
    @Test
    fun theKeysAndARecordAreTheSameAsTheServers() {
        val keys = SidecarCipher.derive("lume-test-token", sn, cn, "video", """{"device_id":"t"}""".toByteArray())
        assertEquals("9599c8e429f2a00d67ccf942a6d84a38e48ddc742527f8eb5a7ea0f673876d4d", SidecarAuth.hex(keys.server))
        assertEquals("5cbe12d1cb37d8074f32cf4b9b9f77689f8a408c9807a0d912a6c87701c370df", SidecarAuth.hex(keys.client))
        val s = SidecarCipher.Sealer(keys.server)
        val two = s.seal(SidecarProtocol.TYPE_PING, 7, "abc".toByteArray()) + s.seal(SidecarProtocol.TYPE_PING, 7, "abc".toByteArray())
        assertEquals(
            "0000001c4f082847809c267e10bfa3f59adb8702375890626af39a1d7eca3b36" +
                "0000001c97c9ef3f9a4d2b704840167e6bc03bd1b82ce5725246c772154c9c3d",
            SidecarAuth.hex(two)
        )
        val (r, inp) = reader(keys.server, two)
        repeat(2) {
            val f = r.readFrame(inp)
            assertEquals(SidecarProtocol.TYPE_PING, f.type)
            assertEquals(7, f.flags)
            assertArrayEquals("abc".toByteArray(), f.payload)
        }
    }

    @Test
    fun aReplayedDroppedOrChangedRecordDoesNotOpen() {
        val k = ByteArray(32) { 7 }
        val s = SidecarCipher.Sealer(k)
        val a = s.seal(SidecarProtocol.TYPE_TEXT_COMMIT, 0, "secret".toByteArray())
        val b = s.seal(SidecarProtocol.TYPE_TEXT_COMMIT, 0, "second".toByteArray())
        // Replayed: a twice.
        run {
            val (r, inp) = reader(k, a + a)
            r.readNext(inp)
            assertTrue(runCatching { r.readNext(inp) }.exceptionOrNull() is IOException)
        }
        // Dropped: b without a.
        run {
            val (r, inp) = reader(k, b)
            assertTrue(runCatching { r.readNext(inp) }.isFailure)
        }
        // Any byte changed, the length included (it is the additional data).
        for (i in a.indices) {
            val c = a.copyOf(); c[i] = (c[i].toInt() xor 1).toByte()
            val (r, inp) = reader(k, c)
            assertTrue("byte $i", runCatching { r.readNext(inp) }.isFailure)
        }
        // Another key.
        run {
            val (r, inp) = reader(ByteArray(32) { 8 }, a)
            assertTrue(runCatching { r.readNext(inp) }.isFailure)
        }
        // Nothing of the text is in the clear.
        assertFalse(String(a, Charsets.ISO_8859_1).contains("secret"))
    }

    @Test
    fun aBigKeyframeOpensAndTheBufferIsReused() {
        val k = ByteArray(32) { 3 }
        val s = SidecarCipher.Sealer(k)
        val big = ByteArray(3_000_000) { (it % 251).toByte() }
        val bytes = s.seal(SidecarProtocol.TYPE_VIDEO_AU, 1, big) + s.seal(SidecarProtocol.TYPE_VIDEO_AU, 0, ByteArray(100))
        val (r, inp) = reader(k, bytes)
        r.readNext(inp)
        assertEquals(3_000_000, r.length)
        assertArrayEquals(big, r.buffer.copyOfRange(r.offset, r.offset + r.length))
        r.readNext(inp)
        assertEquals(100, r.length)
    }

    @Test
    fun aRecordTooBigIsRefusedBeforeReadingIt() {
        val len = SidecarCipher.MAX_RECORD + 1
        val bytes = byteArrayOf((len ushr 24).toByte(), (len ushr 16).toByte(), (len ushr 8).toByte(), len.toByte())
        val (r, inp) = reader(ByteArray(32), bytes)
        val e = runCatching { r.readNext(inp) }.exceptionOrNull()
        assertTrue("$e", e is IOException && e.message!!.contains("tamanho"))
    }

    /** R-F49 6: one key seals and opens at most 2^32 records and MAX_SEALED_BYTES, on both sides. */
    @Test
    fun aWornOutKeyStopsSealingAndOpening() {
        val k = ByteArray(32) { 1 }
        val full = SidecarCipher.Sealer(k).apply { sealed = SidecarCipher.MAX_SEALED_BYTES - 5 }
        assertTrue(runCatching { full.seal(SidecarProtocol.TYPE_PING, 0, ByteArray(10)) }.isFailure)
        val many = SidecarCipher.Sealer(k).apply { counter = SidecarCipher.MAX_RECORDS }
        assertTrue(runCatching { many.seal(SidecarProtocol.TYPE_PING, 0, ByteArray(0)) }.isFailure)
        val rec = SidecarCipher.Sealer(k).seal(SidecarProtocol.TYPE_PING, 0, ByteArray(10))
        val (r1, i1) = reader(k, rec)
        r1.opened = SidecarCipher.MAX_SEALED_BYTES - 5
        assertTrue(runCatching { r1.readNext(i1) }.isFailure)
        val (r2, i2) = reader(k, rec)
        r2.counter = SidecarCipher.MAX_RECORDS
        assertTrue(runCatching { r2.readNext(i2) }.isFailure)
        val (r3, i3) = reader(k, rec)
        r3.readNext(i3)
        assertEquals(10, r3.length)
    }

    @Test
    fun theDirectionsAndChannelsHaveTheirOwnKeys() {
        val v = SidecarCipher.derive("t", sn, cn, "video", "{}".toByteArray())
        val i = SidecarCipher.derive("t", sn, cn, "input", "{}".toByteArray())
        val h = SidecarCipher.derive("t", sn, cn, "video", "{ }".toByteArray())
        assertNotEquals(SidecarAuth.hex(v.server), SidecarAuth.hex(v.client))
        assertNotEquals(SidecarAuth.hex(v.server), SidecarAuth.hex(i.server))
        assertNotEquals(SidecarAuth.hex(v.server), SidecarAuth.hex(h.server))
    }

    /** How long opening takes on this JVM (the tablet's number comes from its log, `open_max_ms`). */
    @Test
    fun openCost() {
        val k = ByteArray(32) { 1 }
        for (size in intArrayOf(40_000, 200_000)) {
            val s = SidecarCipher.Sealer(k)
            val n = 200
            val bytes = java.io.ByteArrayOutputStream()
            repeat(n) { bytes.write(s.seal(SidecarProtocol.TYPE_VIDEO_AU, 0, ByteArray(size))) }
            val (r, inp) = reader(k, bytes.toByteArray())
            var total = 0L
            repeat(n) { r.readNext(inp); total += r.openNanos }
            println("open_cost size=$size open_avg_us=${total / n / 1000.0}")
        }
    }
}
