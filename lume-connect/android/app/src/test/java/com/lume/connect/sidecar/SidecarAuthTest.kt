package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SidecarAuthTest {
    private val sn = "11".repeat(32)
    private val cn = "22".repeat(32)

    @Test
    fun hmacIsTheOneOfRfc4231() {
        val mac = SidecarAuth.hmacSha256(
            "Jefe".toByteArray(),
            "what do ya want for nothing?".toByteArray()
        )
        assertEquals("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843", SidecarAuth.hex(mac))
    }

    /** The same vector is in lume-sidecar's auth.rs: both sides compute the same strings. */
    @Test
    fun theMacsAreTheSameAsTheServers() {
        assertEquals(
            "b1ec8bf42487f4c7e6abf479967a9e0722c98f73c391d090481a9a9cd2f15886",
            SidecarAuth.clientMac("lume-test-token", sn, cn, "video")
        )
        assertEquals(
            "f947afb1c7b97ba6333f665a33610932c71ef49d1d9c31caf7b463e6619aaeb6",
            SidecarAuth.serverMac("lume-test-token", sn, cn, "video")
        )
        assertEquals(
            "7c504f740987b3743f4a8d3c4737cd2ac9bae46b2a5b5aeff2724231c0dfffcc",
            SidecarAuth.clientMac("lume-test-token", sn, cn, "input")
        )
    }

    @Test
    fun onlyAServerThatKnowsTheTokenProvesIt() {
        val good = SidecarAuth.serverMac("lume-test-token", sn, cn, "video")
        assertTrue(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", good))
        assertTrue(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", good.uppercase()))
        assertFalse(SidecarAuth.serverProved("lume-test-token", sn, cn, "input", good))
        assertFalse(SidecarAuth.serverProved("other", sn, cn, "video", good))
        // Echoing the client's own MAC back is no proof.
        val echo = SidecarAuth.clientMac("lume-test-token", sn, cn, "video")
        assertFalse(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", echo))
        assertFalse(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", ""))
    }

    @Test
    fun noncesAreFreshAndWellFormed() {
        val a = SidecarAuth.newNonce()
        val b = SidecarAuth.newNonce()
        assertTrue(SidecarAuth.isNonce(a))
        assertNotEquals(a, b)
        assertFalse(SidecarAuth.isNonce("zz".repeat(32)))
        assertFalse(SidecarAuth.isNonce("11"))
    }
}
