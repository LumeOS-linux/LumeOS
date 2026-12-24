package com.lume.connect.pair

import com.lume.connect.pair.PairExchange.Phase
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class PairExchangeTest {
    @get:Rule
    val tmp = TemporaryFolder()

    /** The computer, saying what `pairing.rs` says. */
    private inner class Pc(val id: String = "gr08") {
        private val e = P256.ephemeral()
        private val nonce = ByteArray(32) { 5 }
        private val ends = PairFormat.Ends(id, "s22")
        private val shown = PairFormat.Shown(e.public, nonce)
        private lateinit var device: PairFormat.Shown
        var key: PairFormat.PairKey? = null
        var code = ""

        fun begin() = x.begin(id, "s22", PairFormat.commitment(ends, shown)).also {
            if (it["r"] == "ok") device = PairFormat.Shown(bytes(it, "point"), bytes(it, "nonce"))
        }

        fun reveal(n: ByteArray = nonce): Map<String, String> {
            val a = PairFormat.agreed(ends, PairFormat.commitment(ends, shown), device, shown, e.agree(device.point)!!)!!
            key = a.key
            code = a.code
            return x.reveal(e.public, n)
        }

        fun prove(k: PairFormat.PairKey = key!!, side: PairFormat.Side = PairFormat.Side.PC): Map<String, String> {
            val c = x.challenge()
            if (c["r"] != "ok") return c
            val mine = ByteArray(32) { 9 }
            val prove = k.forUse(PairFormat.Use.PROVE)
            val said = x.prove(id, "s22", mine, PairFormat.proof(prove, side, ends, bytes(c, "challenge"), mine))
            if (said["r"] == "ok") {
                assertTrue(PairFormat.verifyProof(prove, PairFormat.Side.DEVICE, ends, bytes(c, "challenge"), mine, bytes(said, "proof")))
            }
            return said
        }
    }

    private fun bytes(m: Map<String, String>, k: String) = PairExchange.unhex(m[k])!!

    private class Plain : PairRecord.Mark {
        var there = false
        var lying = false
        override fun exists() = there && !lying
        override fun create() { there = true }
        override fun seal(plain: ByteArray) = plain
        override fun open(sealed: ByteArray) = if (lying) throw java.io.IOException("no answer") else sealed
    }

    private var now = 1_000_000L
    private var unlocked = true
    private lateinit var record: PairRecord
    private lateinit var mark: Plain
    private lateinit var x: PairExchange

    @Before
    fun start() {
        tmp.root.listFiles()!!.forEach { it.delete() }
        mark = Plain()
        record = PairRecord(File(tmp.root, "pair"), mark, {}) { PairRecord.Facts("s22", "tok", true) }
        x = PairExchange(record, { now }, { unlocked })
        assertEquals(Standing.OLD, record.standing())
    }

    private fun compared(pc: Pc = Pc()): Pc {
        assertEquals("ok", pc.begin()["r"])
        assertEquals("ok", pc.reveal()["r"])
        return pc
    }

    private fun paired(): Pc = compared().also {
        x.confirm(it.code)
        assertEquals("ok", it.prove()["r"])
    }

    @Test
    fun bothSeeTheSameCodeAndTheKeyIsKeptOnlyAfterTheProof() {
        val pc = compared()
        assertEquals(Phase.COMPARE, x.view.value.phase)
        assertEquals(pc.code, x.view.value.code)
        assertEquals("no yes here yet", "no_key", pc.prove()["r"])
        x.confirm(pc.code)
        assertEquals("confirmed", x.poll()["phase"])
        assertEquals(Standing.OLD, record.standing())
        assertTrue("no command in the open meanwhile", x.running())
        assertEquals("ok", pc.prove()["r"])
        assertEquals(Standing.KEYED, record.standing())
        assertEquals(Phase.KEPT, x.view.value.phase)
        assertFalse(x.running())
        // The computer lost the answer: it proves again, and nothing changes.
        assertEquals("ok", pc.prove()["r"])
    }

    @Test
    fun onlyTheCodeOnTheScreenIsConfirmed() {
        val pc = compared()
        x.confirm("")
        x.confirm(if (pc.code == "000000") "000001" else "000000")
        assertEquals("compare", x.poll()["phase"])
    }

    @Test
    fun aComputerThatChangesWhatItCommittedToEndsIt() {
        val pc = Pc()
        pc.begin()
        assertEquals("bad", pc.reveal(ByteArray(32) { 6 })["r"])
        assertEquals("failed", x.poll()["phase"])
        assertEquals(Standing.OLD, record.standing())
        // Nor may it show itself twice.
        now += PairExchange.SHORT_WAIT
        val again = compared()
        assertEquals("none", again.reveal()["r"])
    }

    @Test
    fun aProofIsForOneChallengeAndItsOwnSide() {
        val pc = compared()
        x.confirm(pc.code)
        assertEquals("ok", x.challenge()["r"])
        assertEquals("bad", x.prove("gr08", "s22", ByteArray(3), ByteArray(32))["r"])
        assertEquals("none", x.prove("gr08", "s22", ByteArray(32), ByteArray(32))["r"])
        assertEquals("ok", x.challenge()["r"])
        now += PairExchange.CHALLENGE_LASTS
        assertEquals("none", x.prove("gr08", "s22", ByteArray(32), ByteArray(32))["r"])
        assertEquals(Standing.OLD, record.standing())
        assertEquals("ok", pc.prove()["r"])
    }

    @Test
    fun aWrongProofAfterBothYesesClosesAsDifferentCodesDo() {
        for (wrong in listOf<(Pc) -> Map<String, String>>(
            { it.prove(k = PairFormat.PairKey(ByteArray(32))) },
            // The device's own does not come back as the computer's.
            { it.prove(side = PairFormat.Side.DEVICE) },
        )) {
            start()
            val pc = compared()
            x.confirm(pc.code)
            assertEquals("bad_proof", wrong(pc)["r"])
            assertEquals(Phase.DIFFERENT, x.view.value.phase)
            assertEquals(Standing.CLOSED, record.standing())
            assertFalse(x.running())
            assertEquals("no_key", pc.prove()["r"])
        }
    }

    @Test
    fun cancelledOrExpiredNothingChanges() {
        for (end in listOf({ x.cancel(); Unit }, { now += PairExchange.LASTS })) {
            start()
            val pc = compared()
            x.confirm(pc.code)
            end()
            assertFalse(x.running())
            assertEquals("no_key", pc.prove()["r"])
            assertEquals(Standing.OLD, record.standing())
            assertEquals("", x.view.value.code)
        }
    }

    @Test
    fun differentCodesCloseWhateverItWas() {
        compared()
        x.different()
        assertEquals(Standing.CLOSED, record.standing())
        assertEquals("different", x.poll()["phase"])
        // And only while there are codes to compare.
        start()
        assertEquals("none", x.different()["r"])
        assertEquals(Standing.OLD, record.standing())
    }

    @Test
    fun oneAtATimeAndAWaitAfterEachFailure() {
        compared()
        assertEquals("busy", Pc("other").begin()["r"])
        assertEquals("compare", x.poll()["phase"])
        x.cancel()
        assertEquals(mapOf("r" to "wait", "seconds" to "5"), Pc().begin())
        repeat(2) {
            now += PairExchange.SHORT_WAIT
            compared()
            x.cancel()
        }
        now += PairExchange.SHORT_WAIT
        assertEquals("595", Pc().begin()["seconds"])
        now += PairExchange.LONG_WAIT
        paired()
    }

    @Test
    fun aKeyThatDoesNotOpenNowIsNotSaidToBeNone() {
        val pc = paired()
        // Started again, with a Keystore that does not answer.
        record = PairRecord(File(tmp.root, "pair"), mark, {}) { PairRecord.Facts("s22", "tok", true) }
        x = PairExchange(record, { now }, { unlocked })
        mark.lying = true
        assertEquals("not_now", pc.prove()["r"])
        mark.lying = false
        assertEquals("ok", pc.prove()["r"])
        record.close()
        assertEquals("no_key", pc.prove()["r"])
    }

    @Test
    fun withTheScreenLockedNothingBegins() {
        unlocked = false
        assertEquals("locked", Pc().begin()["r"])
        assertFalse(x.running())
    }

    @Test
    fun aKeyIsOnlyReplacedWhenThePersonSaysSoHere() {
        val first = paired()
        val other = Pc("other")
        assertEquals("already_has_key", other.begin()["r"])
        assertTrue(x.view.value.foreign)
        assertEquals("other_key", other.prove(PairFormat.PairKey(ByteArray(32)))["r"])
        assertEquals("ok", first.prove()["r"])
        x.allowReplace()
        now += PairExchange.LASTS
        assertEquals("too late", "already_has_key", other.begin()["r"])
        x.allowReplace()
        compared(other)
        x.cancel()
        assertEquals("cancelled, the one of before stays", "ok", first.prove()["r"])
        now += PairExchange.SHORT_WAIT
        assertEquals("and it was for once", "already_has_key", other.begin()["r"])
        x.allowReplace()
        compared(other)
        x.confirm(other.code)
        assertEquals("ok", other.prove()["r"])
        assertEquals("other_key", first.prove()["r"])
        assertNotEquals(first.code to first.key, other.code to other.key)
    }

    @Test
    fun differentCodesWhileReplacingTakeTheOldKeyToo() {
        val first = paired()
        x.allowReplace()
        compared(Pc("other"))
        x.different()
        assertEquals(Standing.CLOSED, record.standing())
        assertEquals("no_key", first.prove()["r"])
    }

    @Test
    fun rubbishIsAnsweredAndNothingMore() {
        assertEquals("bad", x.begin("", "s22", ByteArray(32))["r"])
        assertEquals("bad", x.begin("gr08", "s22", ByteArray(31))["r"])
        Pc().begin()
        assertEquals("bad", x.reveal(ByteArray(0), ByteArray(0))["r"])
        assertEquals("none", x.prove("gr08", "s22", ByteArray(0), ByteArray(0))["r"])
        assertEquals(Standing.OLD, record.standing())
        for (s in listOf(null, "0", "zz", "-1", "+1", "00".repeat(300))) assertEquals(s, null, PairExchange.unhex(s))
    }
}
