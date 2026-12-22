package com.lume.connect.sidecar

import com.lume.connect.sidecar.SidecarTargets.Plan
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SidecarTargetsTest {
    /** M2: the host of the paired URL, whatever its form. */
    @Test
    fun theHostOfThePairedUrlIsTheRealOne() {
        assertEquals("100.64.0.1", SidecarTargets.hostOfUrl("ws://100.64.0.1:4780/ws"))
        assertEquals("100.64.0.1", SidecarTargets.hostOfUrl("WS://100.64.0.1:4780/ws"))
        assertEquals("100.64.0.1", SidecarTargets.hostOfUrl("wss://user:pass@100.64.0.1:4780/ws"))
        assertEquals("fd7a:115c:a1e0::1", SidecarTargets.hostOfUrl("ws://[fd7a:115c:a1e0::1]:4780/ws"))
        assertEquals("::1", SidecarTargets.hostOfUrl("ws://[::1]:4780/ws"))
        assertEquals("gr08.tailnet.ts.net", SidecarTargets.hostOfUrl(" ws://GR08.tailnet.ts.net:4780/ws "))
        assertNull(SidecarTargets.hostOfUrl("ws://0.0.0.0:4780/ws"))
        assertNull(SidecarTargets.hostOfUrl("ws://[::]:4780/ws"))
        assertNull(SidecarTargets.hostOfUrl("http://100.64.0.1:4780/ws"))
        assertNull(SidecarTargets.hostOfUrl("100.64.0.1:4780"))
        assertNull(SidecarTargets.hostOfUrl(""))
    }

    private val paired = "ws://100.64.0.1:4780/ws"

    /** C1: with the paired token the port is 4785, whatever the caller says. */
    @Test
    fun withThePairedTokenThePortIsFixed() {
        val plan = SidecarTargets.plan(null, "tok", null, 4999, paired)
        assertEquals(Plan.Go(listOf("127.0.0.1", "100.64.0.1"), 4785, "tok"), plan)
    }

    /** M3: hosts outside the pairing are refused, not swapped for the paired ones. */
    @Test
    fun hostsOutsideThePairingAreRefused() {
        for (asked in listOf(listOf("10.0.2.2"), listOf("localhost"), listOf("0.0.0.0"), listOf("::1"),
            listOf("127.0.0.1", "evil.example"))) {
            val plan = SidecarTargets.plan(null, "tok", asked, null, paired)
            assertTrue("$asked: $plan", plan is Plan.Refuse)
        }
        assertEquals(
            Plan.Go(listOf("100.64.0.1"), 4785, "tok"),
            SidecarTargets.plan(null, "tok", listOf("100.64.0.1"), null, paired)
        )
    }

    @Test
    fun withoutPairingNothingGoes() {
        assertTrue(SidecarTargets.plan(null, "  ", null, null, paired) is Plan.Refuse)
    }

    /** A desktop offer brings its own (one-session) token: its hosts and port. */
    @Test
    fun anOfferPicksItsHostsAndPort() {
        assertEquals(
            Plan.Go(listOf("192.168.1.5"), 4790, "offer"),
            SidecarTargets.plan("offer", "tok", listOf("192.168.1.5"), 4790, paired)
        )
    }

    /** F49: with the paired token, the addresses the desktop announced are known too, on its port. */
    @Test
    fun theAnnouncedHostsAndPortGoWithThePairedToken() {
        val a = SidecarHosts.Announced(listOf("192.168.0.10", "100.85.1.2"), 4790, 3, "pc")
        val plan = SidecarTargets.plan(null, "tok", null, 4999, paired, a)
        assertEquals(Plan.Go(listOf("127.0.0.1", "192.168.0.10", "100.85.1.2", "100.64.0.1"), 4790, "tok"), plan)
        // Asking for one of them is fine; for anything else, still refused.
        assertEquals(
            Plan.Go(listOf("192.168.0.10"), 4790, "tok"),
            SidecarTargets.plan(null, "tok", listOf("192.168.0.10"), null, paired, a)
        )
        assertTrue(SidecarTargets.plan(null, "tok", listOf("192.168.0.99"), null, paired, a) is Plan.Refuse)
    }

    /** Its own token proves nothing: an offer never goes out of the home network. */
    @Test
    fun anOfferFromOutsideIsRefused() {
        for (h in listOf("203.0.113.7", "evil.example", "localhost", "169.254.1.1"))
            assertTrue(h, SidecarTargets.plan("offer", "tok", listOf("192.168.1.5", h), 4790, paired) is Plan.Refuse)
        assertTrue(SidecarTargets.plan("offer", "tok", listOf("127.0.0.1", "100.64.0.9"), 4790, paired) is Plan.Go)
    }
}
