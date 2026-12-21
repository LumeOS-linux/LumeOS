package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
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
        assertEquals(listOf("10.0.0.5", "fd7a:115c:a1e0::9"), a.hosts)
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
        assertTrue(SidecarHosts.isTailscale("fd7a:115c:a1e0::1"))
    }
}
