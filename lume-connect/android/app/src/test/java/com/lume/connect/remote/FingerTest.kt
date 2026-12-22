package com.lume.connect.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FingerTest {
    private val sent = mutableListOf<Finger.Piece>()
    private val f = Finger { sent += it }

    /** Android's rule: a piece that continues starts where the last one ended, finger still down. */
    private fun checkChain() = sent.zipWithNext { a, b ->
        assertEquals("$a then $b", a.last, b.first)
        if (!b.first) assertEquals(a.x1 to a.y1, b.x0 to b.y0)
    }

    private fun drain() {
        var n = -1
        while (n != sent.size) { n = sent.size; f.done() }
    }

    @Test
    fun aClickGoesDownAndUp() {
        f.press(10f, 20f)
        f.release(10f, 20f)
        assertEquals(1, sent.size)
        drain()
        assertEquals(listOf(false, true), sent.map { it.last })
        checkChain()
    }

    @Test
    fun aDragFollowsAndSkipsWhatItIsLateFor() {
        f.press(0f, 0f)
        f.move(5f, 0f); f.move(9f, 1f)
        assertEquals(1, sent.size)
        f.done()
        assertEquals(9f to 1f, sent.last().x1 to sent.last().y1)
        // Held still: nothing is sent, and the finger stays (a long press).
        f.done()
        assertEquals(2, sent.size)
        f.release(20f, 1f)
        drain()
        assertTrue(sent.last().last)
        assertEquals(20f, sent.last().x1)
        checkChain()
    }

    @Test
    fun twoQuickClicksAreTwoTaps() {
        f.press(3f, 3f); f.release(3f, 3f); f.press(4f, 3f); f.release(4f, 3f)
        drain()
        assertEquals(2, sent.count { it.first })
        assertEquals(2, sent.count { it.last })
        checkChain()
    }

    @Test
    fun aTouchOfTheirOwnHandEndsItUntilTheNextPress() {
        f.press(1f, 1f)
        f.cancelled()
        f.move(50f, 50f)
        assertEquals(1, sent.size)
        f.release(50f, 50f)
        assertEquals(1, sent.size)
        f.press(2f, 2f)
        assertTrue(sent.last().first)
    }

    @Test
    fun theWheelScrollsStopsAndLifts() {
        f.wheel(100f, 500f, 0f, -120f)
        f.done()
        f.wheel(100f, 500f, 0f, -120f)
        drain()
        assertEquals(260f, sent.last().y0)
        // Still before it goes up, but for a px: no fling.
        assertEquals(Finger.HOLD_MS to 261f, sent.last().ms to sent.last().y1)
        assertTrue(sent.last().last && sent.dropLast(1).none { it.last })
        checkChain()
    }

    @Test
    fun theEndOfAVisitLiftsTheFinger() {
        f.press(1f, 1f); f.done()
        f.lift()
        drain()
        assertTrue(sent.last().last)
        checkChain()
        assertFalse(sent.drop(1).any { it.first })
    }

    @Test
    fun nothingWaitingGoesOnAfterTheVisit() {
        // Two quick clicks: the button is up already, the second tap not sent yet.
        f.press(3f, 3f); f.release(3f, 3f); f.press(4f, 3f); f.release(4f, 3f)
        f.lift()
        drain()
        assertEquals(1, sent.count { it.first })
        assertTrue(sent.last().last)
        // A scroll with more to go: it only stops and comes up.
        sent.clear()
        f.wheel(50f, 50f, 0f, 60f); f.wheel(50f, 50f, 0f, 60f)
        f.lift()
        drain()
        assertTrue(sent.none { it.y1 > 52f })
        assertTrue(sent.last().last)
        checkChain()
        // And nothing at all when nothing was going on.
        sent.clear()
        f.lift()
        assertTrue(sent.isEmpty())
    }
}
