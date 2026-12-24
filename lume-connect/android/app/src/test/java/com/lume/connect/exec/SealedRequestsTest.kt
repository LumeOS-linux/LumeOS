package com.lume.connect.exec

import com.lume.connect.pair.P256
import com.lume.connect.pair.PairFormat
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Base64

class SealedRequestsTest {
    private val k1 = PairFormat.PairKey(ByteArray(32) { 7 }).forUse(PairFormat.Use.EXEC)
    private val k2 = PairFormat.PairKey(ByteArray(32) { 8 }).forUse(PairFormat.Use.EXEC)
    private var key: ByteArray? = k1
    private var now = 1_000_000L
    private val sent = ArrayList<JSONObject>()
    private val ran = java.util.concurrent.CopyOnWriteArrayList<String>()
    private val x = SealedRequests({ "s22" }, { key }, { now }, { to, m -> assertEquals("gr08", to); sent += m }) {
        ran += it.getString("command")
        JSONObject().put("ok", true).put("stdout", it.getString("command"))
    }
    private var last = 0

    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }
    private fun bytes(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    /** The computer, saying what `sealed.rs` says. */
    private inner class Pc(exec: ByteArray = k1, val way: String = "relay", device: String = "s22") {
        private val e = P256.ephemeral()
        private val raw = ByteArray(16).also { it[14] = (++last / 256).toByte(); it[15] = last.toByte() }
        private val shown = PairFormat.Shown(e.public, ByteArray(32) { 3 })
        private val shake = PairFormat.Handshake(exec, PairFormat.Ends("gr08", device), raw, shown)
        val opening: JSONObject = JSONObject().put("k", "open").put("id", hex(raw)).put("nonce", hex(ByteArray(32) { 3 }))
            .put("point", hex(e.public)).put("proof", hex(shake.openProof()))
        private lateinit var boxes: Pair<PairFormat.SealBox, PairFormat.SealBox>

        fun open(): JSONObject? {
            val before = sent.size
            hear(opening, way)
            if (sent.size == before) return null
            val m = sent.last()
            assertEquals("ready", m.getString("k"))
            val theirs = PairFormat.Shown(bytes(m.getString("point")), bytes(m.getString("nonce")))
            assertTrue(shake.verifyReadyProof(theirs, bytes(m.getString("proof"))))
            boxes = shake.boxes(theirs, e.agree(bytes(m.getString("point")))!!)
            return m
        }

        fun request(command: String = "id"): JSONObject = JSONObject().put("k", "request").put("id", hex(raw)).put(
            "box", Base64.getEncoder().encodeToString(boxes.first.seal(JSONObject().put("type", "exec").put("command", command).toString().toByteArray()))
        )

        fun answer(): JSONObject {
            val m = sent.last()
            assertEquals("response", m.getString("k"))
            return JSONObject(String(boxes.second.open(Base64.getDecoder().decode(m.getString("box")))!!))
        }
    }

    private fun hear(m: JSONObject, way: String = "relay") = runBlocking { x.hear("gr08", way, m) }

    @Test
    fun aRequestRunsOnceAndItsAnswerComesSealed() {
        val pc = Pc()
        assertNotNull(pc.open())
        val r = pc.request("getprop")
        // The way may change in between.
        hear(r, "direct")
        assertEquals("getprop", pc.answer().getString("stdout"))
        hear(r)
        hear(pc.opening)
        assertEquals(listOf("getprop"), ran)
        assertEquals(2, sent.size)
    }

    @Test
    fun twoCopiesAtTheSameTimeRunOnce() = repeat(50) {
        val pc = Pc()
        pc.open()
        val r = pc.request()
        ran.clear()
        val gate = java.util.concurrent.CyclicBarrier(4)
        List(4) { kotlin.concurrent.thread { gate.await(); hear(r) } }.forEach { it.join() }
        assertEquals(1, ran.size)
        assertEquals("id", pc.answer().getString("stdout"))
    }

    @Test
    fun whatWasWastedTodayDoesNotHoldTomorrow() {
        repeat(SealedRequests.PENDING) { assertNotNull(Pc().open()) }
        now += 86_400_000
        assertNotNull(Pc().open())
    }

    @Test
    fun whatDoesNotProveTheKeyGetsNoAnswer() {
        assertNull(Pc(exec = k2).open())
        assertNull("for another device", Pc(device = "tab").open())
        val pc = Pc()
        for ((field, value) in listOf("proof" to "00", "point" to "04", "nonce" to "zz", "id" to "x", "id" to "A".repeat(32))) {
            hear(JSONObject(pc.opening.toString()).put(field, value))
        }
        hear(JSONObject(pc.opening.toString()).put("point", hex(byteArrayOf(4) + ByteArray(64))))
        hear(JSONObject().put("k", "request").put("id", "00".repeat(16)).put("box", "AAAA"))
        hear(JSONObject())
        assertTrue(sent.isEmpty())
        key = null
        assertNull(Pc().open())
    }

    @Test
    fun rubbishUnderItsIdDoesNotCancelTheTrueOne() {
        val pc = Pc()
        pc.open()
        val id = pc.opening.getString("id")
        for (box in listOf("", "?", "AAAA", Base64.getEncoder().encodeToString(ByteArray(80)))) {
            hear(JSONObject().put("k", "request").put("id", id).put("box", box))
        }
        assertTrue(ran.isEmpty())
        hear(pc.request())
        assertEquals("id", pc.answer().getString("stdout"))
    }

    @Test
    fun aRequestIsForFiveSecondsAndForTheKeyItWasOpenedWith() {
        val soon = Pc()
        soon.open()
        now += SealedRequests.LASTS - 1
        hear(soon.request())
        assertEquals(1, ran.size)
        val late = Pc()
        late.open()
        now += SealedRequests.LASTS
        hear(late.request())
        val changed = Pc()
        changed.open()
        val r = changed.request()
        for (k in listOf(k2, null)) {
            key = k
            hear(r)
        }
        assertEquals(1, ran.size)
    }

    @Test
    fun openingsPlayedAgainShutTheirWayAndNoOther() {
        val recorded = List(300) { Pc() }
        var answered = 0
        // Those of before the last 256 are not remembered: they are played round and round.
        repeat(3) {
            for (pc in recorded) {
                if (pc.open() != null) answered++
                now += 100
            }
        }
        assertTrue("$answered", answered < 60)
        assertTrue(ran.isEmpty())
        val direct = Pc(way = "direct")
        assertNotNull(direct.open())
        hear(direct.request(), "direct")
        assertEquals(1, ran.size)
        // Left alone, the relay's opens again, and one true request forgives it.
        now += 60_000
        val pc = Pc()
        assertNotNull(pc.open())
        hear(pc.request())
        assertEquals(2, ran.size)
    }

    @Test
    fun eightWaitByEachWayAndAPlaceComesBack() {
        val eight = List(8) { Pc().also { assertNotNull(it.open()) } }
        assertNull(Pc().open())
        assertNotNull(Pc(way = "direct").open())
        hear(eight[3].request(), "direct")
        assertNotNull(Pc().open())
        assertNull(Pc().open())
    }

    @Test
    fun theBrakeGrowsAndATrueRequestTakesItOff() {
        fun waste() = repeat(SealedRequests.PENDING) { assertNotNull(Pc().open()) }.also { now += SealedRequests.LASTS }
        for (pause in SealedRequests.PAUSES.toList() + 60_000) {
            waste()
            assertNull(Pc().open())
            now += pause - 1
            assertNull(Pc().open())
            now += 1
        }
        val pc = Pc()
        assertNotNull(pc.open())
        hear(pc.request())
        waste()
        assertNull(Pc().open())
        now += SealedRequests.PAUSES[0]
        assertNotNull(Pc().open())
    }

    @Test
    fun onesThatFailAreAnsweredToo() {
        val broken = SealedRequests({ "s22" }, { key }, { now }, { _, m -> sent += m }) { error("no") }
        val pc = Pc()
        runBlocking { broken.hear("gr08", "relay", pc.opening) }
        assertEquals("ready", sent.last().getString("k"))
    }
}
