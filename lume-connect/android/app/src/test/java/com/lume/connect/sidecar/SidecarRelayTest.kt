package com.lume.connect.sidecar

import com.lume.connect.pair.PairFormat
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SidecarRelayTest {
    /** The same vector is in lumed's sidecar_meet.rs. */
    @Test
    fun theRequestIsTheOneLumedTakes() {
        val key = PairFormat.PairKey(ByteArray(32) { 7 }).forUse(PairFormat.Use.SIDECAR)
        val r = SidecarRelay.request(key, "s22", "a1".repeat(16), 1_800_000_000_000)
        assertEquals("dc32fdeaad7166bed97c1105c3475a5a26802ce7f58bea9132b87c22069e10c8", r.getString("mac"))
        assertEquals("a1".repeat(16), r.getString("session"))
        assertEquals(1_800_000_000_000, r.getLong("at_ms"))
    }

    /** The same vector is in lume-sidecar's relay.rs. */
    @Test
    fun theKeyOfTheSessionIsTheSameAsTheDesktops() {
        assertEquals("fd2d0683496df0ad02b6920258a25b2533d0263689231448d83b9e52c13df0e2", SidecarRelay.door(ByteArray(32) { 7 }, "a1".repeat(16)))
    }

    @Test
    fun aSessionIsNewEachTime() {
        val (a, b) = SidecarRelay.newSession() to SidecarRelay.newSession()
        assertTrue(a.length == 32 && a != b)
    }

    @Test
    fun thePictureIsBroughtDownAndKeepsItsShape() {
        assertEquals(1280 to 800, SidecarRelay.size(1920, 1200))
        assertEquals(1280 to 800, SidecarRelay.size(2560, 1600))
        assertEquals(800 to 1280, SidecarRelay.size(1600, 2560))
        assertEquals(1280 to 592, SidecarRelay.size(2336, 1080))
        assertEquals(1024 to 640, SidecarRelay.size(1024, 640))
    }

    @Test
    fun theFirstTryIsLongerWithTheRelay() {
        assertEquals(SidecarClient.FIRST_CONNECT_FOR_MS, SidecarClient.limitMs(false, false))
        assertTrue(SidecarClient.limitMs(false, false, relay = true) > SidecarClient.FIRST_CONNECT_FOR_MS)
        assertEquals(SidecarClient.RECONNECT_FOR_MS, SidecarClient.limitMs(true, false, relay = true))
    }
}
