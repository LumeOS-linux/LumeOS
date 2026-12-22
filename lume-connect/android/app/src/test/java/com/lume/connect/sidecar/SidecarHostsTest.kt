package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import com.lume.connect.connection.HomeAddress
import org.junit.Test

class SidecarHostsTest {
    @Test
    fun anAnnouncementIsReadWithLanFirst() {
        val a = SidecarHosts.parse("""{"host_ips":["100.85.1.2","192.168.0.10"],"port":4785,"protocol":3}""", "pc")!!
        assertEquals(listOf("192.168.0.10", "100.85.1.2"), a.hosts)
        assertEquals(4785, a.port)
        assertEquals(3, a.protocol)
        assertEquals("pc", a.from)
    }

    @Test
    fun namesLoopbackAndJunkAreLeftOut() {
        val a = SidecarHosts.parse(
            """{"host_ips":["evil.example","127.0.0.1","0.0.0.0","::1","::","224.0.0.1","300.1.1.1","10.0.0.5","fd7a:115c:a1e0::9","0:0:0:0:0:0:0:1",":::","fe80::1","ff02::1","1:2:3:4:5:6:7:8:9"],"port":4790,"protocol":3}""",
            "pc"
        )!!
        assertEquals(listOf("10.0.0.5"), a.hosts)
        assertNull(SidecarHosts.parse("""{"host_ips":["localhost"],"port":4785,"protocol":3}""", "pc"))
        assertNull(SidecarHosts.parse("""{"host_ips":["10.0.0.5"],"port":0,"protocol":3}""", "pc"))
        assertNull(SidecarHosts.parse("""{"host_ips":["10.0.0.5"],"port":70000,"protocol":3}""", "pc"))
        assertNull(SidecarHosts.parse("not json", "pc"))
    }

    @Test
    fun atMostEightAreTaken() {
        val many = (1..20).joinToString(",") { "\"10.0.0.$it\"" }
        assertEquals(SidecarHosts.MAX_HOSTS, SidecarHosts.parse("""{"host_ips":[$many],"port":4785,"protocol":3}""", "pc")!!.hosts.size)
    }

    @Test
    fun anotherProtocolIsNotTaken() {
        for (p in listOf("", ",\"protocol\":2", ",\"protocol\":4")) {
            assertNull(p, SidecarHosts.parse("""{"host_ips":["10.0.0.5"],"port":4785$p}""", "pc"))
        }
    }

    @Test
    fun tailscaleIsItsOwnRange() {
        assertTrue(SidecarHosts.isTailscale("100.85.137.118"))
        assertTrue(SidecarHosts.isTailscale("100.64.0.1"))
        assertFalse(SidecarHosts.isTailscale("100.128.0.1"))
        assertFalse(SidecarHosts.isTailscale("100.1.2.3"))
        assertFalse(SidecarHosts.isTailscale("192.168.0.10"))
    }

    /** What a relay taken over may say: nothing out of the home network and the tailnet gets in. */
    @Test
    fun publicAddressesAndNamesAreLeftOut() {
        assertNull(SidecarHosts.parse("""{"host_ips":["203.0.113.7","8.8.8.8","2001:db8::1","169.254.1.1","evil.example","010.0.0.5","100.64.0.0"],"port":4785,"protocol":3}""", "pc"))
        // As resolved, not as written.
        assertNull(HomeAddress.resolve("localhost", tailnet = true))
        assertNull(HomeAddress.resolve("8.8.8.8", tailnet = true))
        assertNull(HomeAddress.resolve("fd7a:115c:a1e0::1", tailnet = true))
        assertEquals("192.168.0.10", HomeAddress.resolve("192.168.0.10", tailnet = true)!!.hostAddress)
    }

    @Test
    fun anAddressNotLetInYetIsToldApart() {
        val a = SidecarHosts.Announced(listOf("192.168.0.10", "100.85.1.2"), 4785, 3, "pc")
        assertEquals(a, SidecarHosts.unknown(a, emptySet()))
        val some = setOf(SidecarHosts.place("192.168.0.10", 4785))
        assertEquals(listOf("100.85.1.2"), SidecarHosts.unknown(a, some)!!.hosts)
        assertNull(SidecarHosts.unknown(a, some + SidecarHosts.place("100.85.1.2", 4785)))
        // The same address on another port is another place.
        assertEquals(a.hosts, SidecarHosts.unknown(a.copy(port = 4999), some)!!.hosts)
    }
}
