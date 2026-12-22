package com.lume.connect.pair

import com.lume.connect.pair.PairFormat.Ends
import com.lume.connect.pair.PairFormat.Handshake
import com.lume.connect.pair.PairFormat.Shown
import com.lume.connect.pair.PairFormat.Side
import com.lume.connect.pair.PairFormat.Use
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.math.BigInteger
import java.security.KeyFactory
import java.security.spec.ECPrivateKeySpec

/** Against the vectors `pair.rs` is tested with too. */
class PairFormatTest {
    private val vectors = JSONObject(javaClass.getResource("/pair-vectors.json")!!.readText())

    private fun list(name: String) =
        vectors.getJSONArray(name).let { a -> (0 until a.length()).map(a::getJSONObject) }.also { assertFalse(it.isEmpty()) }

    private fun unhex(s: String) = ByteArray(s.length / 2) { s.substring(2 * it, 2 * it + 2).toInt(16).toByte() }
    private fun JSONObject.hex(name: String) = unhex(getString(name))
    private fun JSONObject.ends() = Ends(getString("pc"), getString("device"))
    private fun JSONObject.shown(who: String) = Shown(hex("${who}_point"), hex("${who}_nonce"))

    private fun JSONObject.ephemeral(who: String) = P256.Ephemeral(
        KeyFactory.getInstance("EC").generatePrivate(ECPrivateKeySpec(BigInteger(1, hex("${who}_private")), P256.params)),
        hex("${who}_point")
    )

    private fun onlyThis(proof: ByteArray, verify: (ByteArray) -> Boolean) {
        assertTrue(verify(proof))
        assertFalse(verify(proof.copyOf().also { it[31] = (it[31].toInt() xor 1).toByte() }))
        assertFalse(verify(proof.copyOf(31)))
        assertFalse(verify(proof + 0))
        assertFalse(verify(ByteArray(0)))
    }

    @Test
    fun `a secret or key of another size is no input`() {
        val v = list("pairings").first()
        val commit = v.hex("commit")
        for (n in listOf(0, 31, 33)) {
            assertThrows(IllegalArgumentException::class.java) {
                PairFormat.agreed(v.ends(), commit, v.shown("device"), v.shown("pc"), ByteArray(n))
            }
            assertThrows(IllegalArgumentException::class.java) {
                PairFormat.proof(ByteArray(n), Side.PC, v.ends(), v.hex("d1"), v.hex("d2"))
            }
        }
    }

    @Test
    fun `the two sides reach the vectors' secret`() {
        for (v in list("pairings") + list("sealed")) {
            val name = v.getString("name")
            assertArrayEquals(name, v.hex("shared"), v.ephemeral("pc").agree(v.hex("device_point")))
            assertArrayEquals(name, v.hex("shared"), v.ephemeral("device").agree(v.hex("pc_point")))
        }
    }

    @Test
    fun `the pairing is the vectors'`() {
        for (v in list("pairings")) {
            val name = v.getString("name")
            val (pc, device) = v.shown("pc") to v.shown("device")
            val commit = PairFormat.commitment(v.ends(), pc)
            assertArrayEquals(name, v.hex("commit"), commit)
            val got = PairFormat.agreed(v.ends(), commit, device, pc, v.hex("shared"))!!
            assertNull("not what was committed to", PairFormat.agreed(v.ends(), commit, device, device, v.hex("shared")))
            assertArrayEquals(name, v.hex("key"), got.key.bytes)
            assertEquals(v.getString("code"), got.code)
            for (use in Use.entries) {
                assertArrayEquals(use.name, v.getJSONObject("uses").hex(use.name.lowercase()), got.key.forUse(use))
            }
            val k = got.key.forUse(Use.PROVE)
            assertArrayEquals(v.hex("pc_proof"), PairFormat.proof(k, Side.PC, v.ends(), v.hex("d1"), v.hex("d2")))
            assertArrayEquals(v.hex("device_proof"), PairFormat.proof(k, Side.DEVICE, v.ends(), v.hex("d1"), v.hex("d2")))
            onlyThis(v.hex("pc_proof")) { PairFormat.verifyProof(k, Side.PC, v.ends(), v.hex("d1"), v.hex("d2"), it) }
            assertFalse(PairFormat.verifyProof(k, Side.DEVICE, v.ends(), v.hex("d1"), v.hex("d2"), v.hex("pc_proof")))
        }
    }

    @Test
    fun `a sealed request is the vectors'`() {
        for (v in list("sealed")) {
            val h = Handshake(v.hex("exec_key"), v.ends(), v.hex("id"), v.shown("pc"))
            assertArrayEquals(v.getString("name"), v.hex("open_proof"), h.openProof())
            assertArrayEquals(v.hex("ready_proof"), h.readyProof(v.shown("device")))
            onlyThis(v.hex("open_proof")) { h.verifyOpenProof(it) }
            onlyThis(v.hex("ready_proof")) { h.verifyReadyProof(v.shown("device"), it) }
            val (req, res) = h.boxes(v.shown("device"), v.hex("shared"))
            for ((box, way) in listOf(req to "req", res to "res")) {
                assertArrayEquals(way, v.hex("${way}_key"), box.key)
                assertArrayEquals(way, v.hex("${way}_plain"), box.open(v.hex("${way}_sealed")))
                assertArrayEquals(way, v.hex("${way}_sealed"), box.seal(v.hex("${way}_plain")))
                assertThrows(IllegalStateException::class.java) { box.seal(ByteArray(1)) }
            }
        }
    }

    @Test
    fun `points that are not of the curve are refused`() {
        val good = vectors.getJSONObject("good_points")
        for (name in good.keys()) assertNotNull(name, P256.ephemeral().agree(good.hex(name)))
        val bad = vectors.getJSONObject("bad_points")
        assertTrue(bad.length() >= 11)
        for (name in bad.keys()) assertNull(name, P256.ephemeral().agree(bad.hex(name)))
    }

    @Test
    fun `new sides agree, and each point is 65 bytes`() {
        repeat(300) { // one coordinate in 128 is shorter than 32 bytes
            val (a, b) = P256.ephemeral() to P256.ephemeral()
            assertEquals(P256.POINT_LEN, a.public.size)
            assertArrayEquals(a.agree(b.public)!!, b.agree(a.public))
        }
    }

    @Test
    fun `a box opens only its own message, and rubbish does not spend it`() {
        val (v, w) = list("sealed")
        fun boxes(ends: Ends, id: ByteArray) =
            Handshake(v.hex("exec_key"), ends, id, v.shown("pc")).boxes(v.shown("device"), v.hex("shared"))
        val (req, res) = boxes(v.ends(), v.hex("id"))
        val sealed = v.hex("req_sealed")
        for (n in 0..17) assertNull("$n bytes", req.open(ByteArray(n)))
        for (i in sealed.indices) {
            assertNull("byte $i changed", req.open(sealed.copyOf().also { it[i] = (it[i].toInt() xor 1).toByte() }))
        }
        assertNull(req.open(sealed.copyOf(sealed.size - 1)))
        assertNull("the request as its own response", res.open(sealed))
        assertNull("other ends", boxes(w.ends(), v.hex("id")).first.open(sealed))
        assertNull("another id", boxes(v.ends(), w.hex("id")).first.open(sealed))
        assertNotNull("the true one still opens", req.open(sealed))
    }
}
