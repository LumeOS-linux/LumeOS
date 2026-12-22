package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AskPaceTest {
    private var t = 0L
    private val p = AskPace { t }
    private val W = 60_000L

    @Test
    fun oneQuestionAtATime() {
        val a = p.ask(W)!!
        repeat(1000) { assertNull(p.ask(W)) }
        assertEquals(AskPace.Answer.YES, p.answered(a, true))
        assertNull("answered once", p.answered(a, true))
        assertNotNull(p.ask(W))
    }

    @Test
    fun aNoIsFollowedByEverLongerQuiet() {
        val waits = List(6) {
            assertEquals(AskPace.Answer.NO, p.answered(p.ask(W)!!, false))
            val from = t
            while (p.ask(W).also { q -> if (q != null) { p.answered(q, true) } } == null) t += 1_000
            // The yes above starts it over: say no as many times again.
            val waited = (t - from) / 60_000
            repeat(it + 1) { p.answered(p.ask(W)!!, false); t += 200 * 60_000L }
            waited
        }
        assertEquals(1L, waits.first())
        assertEquals(120L, waits.last())
        assertEquals(waits.sorted(), waits)
    }

    @Test
    fun onlyTheOpenQuestionIsAnswered() {
        assertNull(p.answered(0, true))
        val a = p.ask(W)!!
        p.answered(a, false)
        t += 60_000
        val b = p.ask(W)!!
        assertNull("the one before", p.answered(a, true))
        assertEquals(AskPace.Answer.YES, p.answered(b, true))
    }

    /** The device slept: no timer ran, and the clock is what says it is over. */
    @Test
    fun aYesAfterItsTimeIsNone() {
        val a = p.ask(W)!!
        t += W - 1
        assertFalse(p.overdue(a))
        assertTrue(p.isOpen(a))
        t += 1
        assertTrue(p.overdue(a))
        assertFalse(p.isOpen(a))
        assertEquals(AskPace.Answer.LATE, p.answered(a, true))
        assertNull("quiet as after a no", p.ask(W))
        t += 60_000
        val b = p.ask(W)!!
        assertFalse("the one before", p.overdue(a) || p.isOpen(a))
        assertFalse(p.isOpen(0))
        t += W - 1
        assertEquals("in time", AskPace.Answer.YES, p.answered(b, true))
    }

    @Test
    fun anUnusualPortIsTold() {
        assertEquals("192.168.0.10, 100.85.1.2", SidecarAsk.places(listOf("192.168.0.10", "100.85.1.2"), 4785))
        assertEquals("192.168.0.10:4999, 100.85.1.2:4999", SidecarAsk.places(listOf("192.168.0.10", "100.85.1.2"), 4999))
    }

    /** The app was killed with a question up: its number is nobody's in the new run. */
    @Test
    fun aQuestionOfBeforeAnswersNoneOfNow() {
        val before = AskPace(1_000) { t }.ask(W)!!
        val now = AskPace(77_000) { t }
        val b = now.ask(W)!!
        assertFalse(now.isOpen(before))
        assertNull(now.answered(before, true))
        assertTrue(now.isOpen(b))
    }
}
