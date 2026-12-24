package com.lume.connect.inuse

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class UsesTest {
    @Test
    fun `swiped away it comes back with the next turn and not before`() {
        val u = Uses()
        u.set(Use.MIRROR, Turn(5, "gr08", Road.WIFI))
        assertTrue(u.shown(Use.MIRROR))
        u.dismissed(Use.MIRROR)
        // The mirror says the same turn again, or its way changes.
        u.set(Use.MIRROR, Turn(5, "gr08", Road.TAILNET))
        assertFalse(u.shown(Use.MIRROR))
        u.set(Use.MIRROR, null)
        u.set(Use.MIRROR, Turn(5, "gr08", Road.WIFI))
        assertFalse(u.shown(Use.MIRROR))
        assertTrue(u.shown(Use.SIDECAR))
        u.set(Use.MIRROR, Turn(9, "gr08", Road.WIFI))
        assertTrue(u.shown(Use.MIRROR))
    }

    @Test
    fun `the service's own, swiped with nothing on, waits for something to be on`() {
        val u = Uses()
        u.dismissed(Use.UNIVERSAL)
        u.set(Use.UNIVERSAL, null)
        assertFalse(u.shown(Use.UNIVERSAL))
        u.set(Use.UNIVERSAL, Turn(1, "", Road.WIFI))
        assertTrue(u.shown(Use.UNIVERSAL))
    }

    @Test
    fun `a drop of the way is within the turn, a pause ends it when it is over`() {
        val t = UniversalTurns()
        assertEquals(null, t.at(0, active = false, paused = false))
        assertEquals(10L, t.at(10, active = true, paused = false))
        assertEquals(null, t.at(20, active = false, paused = false))
        assertEquals(null, t.at(30, active = false, paused = false))
        assertEquals(10L, t.at(19 + UniversalTurns.SAME_MS, active = true, paused = false))
        assertEquals(10L, t.at(70_000, active = false, paused = true))
        assertEquals(80_000L, t.at(80_000, active = true, paused = false))
        t.at(90_000, active = false, paused = false)
        assertEquals(150_000L, t.at(150_000, active = true, paused = false))
    }

    @Test
    fun `it says which computer and by which way`() {
        assertEquals("gr08 · Tailscale", Turn(1, "gr08", Road.TAILNET).line())
        assertEquals("Seu computador · Cabo", Turn(1, "", Road.CABLE).line())
        assertEquals("gr08", Turn(1, "gr08", Road.WIFI, paused = true).line())
    }
}
