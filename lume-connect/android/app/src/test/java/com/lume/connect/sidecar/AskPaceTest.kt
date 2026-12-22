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

    @Test
    fun oneQuestionAtATime() {
        val a = p.ask()!!
        repeat(1000) { assertNull(p.ask()) }
        assertTrue(p.answered(a, true))
        assertFalse("answered once", p.answered(a, true))
        assertNotNull(p.ask())
    }

    @Test
    fun aNoIsFollowedByEverLongerQuiet() {
        val waits = List(6) {
            assertTrue(p.answered(p.ask()!!, false))
            val from = t
            while (p.ask().also { q -> if (q != null) { p.answered(q, true) } } == null) t += 1_000
            // The yes above starts it over: say no as many times again.
            val waited = (t - from) / 60_000
            repeat(it + 1) { p.answered(p.ask()!!, false); t += 200 * 60_000L }
            waited
        }
        assertEquals(1L, waits.first())
        assertEquals(120L, waits.last())
        assertEquals(waits.sorted(), waits)
    }

    @Test
    fun onlyTheOpenQuestionIsAnswered() {
        assertFalse(p.answered(0, true))
        val a = p.ask()!!
        p.answered(a, false)
        t += 60_000
        val b = p.ask()!!
        assertFalse("the last one, late", p.answered(a, true))
        assertTrue(p.answered(b, true))
    }
}
