package com.lume.connect.sidecar

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SidecarTransportTest {
    private val hosts = listOf(SidecarTargets.USB_HOST, "192.168.0.10", "100.85.1.2")

    @Test
    fun theCableTheWifiOrEitherIsDialed() {
        assertEquals(hosts, SidecarTransport.filter(hosts, SidecarTransport.Choice.AUTO))
        assertEquals(listOf(SidecarTargets.USB_HOST), SidecarTransport.filter(hosts, SidecarTransport.Choice.USB))
        assertEquals(listOf("192.168.0.10", "100.85.1.2"), SidecarTransport.filter(hosts, SidecarTransport.Choice.WIFI))
    }

    @Test
    fun theChoiceGoesInTheHelloAndComesBackAsSent() {
        val kept = SidecarTransport.Kept(SidecarTransport.Choice.USB, 1_766_000_000_000)
        val hello = SidecarProtocol.buildClientHelloJson(
            deviceId = "tab", deviceName = "Tab", width = 1920, height = 1200, fps = 60, dpi = 240,
            bitrateKbps = 20_000, mode = "extend", placement = "right", transport = kept
        )
        // The key the host keeps the choice under, and the one the Settings write: the pairing's id.
        assertEquals("tab", hello.getString("device_id"))
        val sent = hello.getJSONObject("transport")
        assertEquals("usb", sent.getString("transport"))
        assertEquals(1_766_000_000_000, sent.getLong("changed_at_ms"))
        assertEquals(kept, SidecarTransport.parse(sent))
        assertFalse(SidecarProtocol.buildClientHelloJson(
            deviceId = "tab", deviceName = "Tab", width = 1920, height = 1200, fps = 60, dpi = 240,
            bitrateKbps = 20_000, mode = "extend", placement = "right"
        ).has("transport"))
    }

    @Test
    fun theServerHelloCarriesTheChoiceTheHostHolds() {
        val refused = """{"ok":false,"error":"Este aparelho está configurado para conectar só pelo cabo (USB)","transport":{"transport":"usb","changed_at_ms":5}}"""
        val h = SidecarProtocol.parseServerHello(refused.toByteArray())
        assertEquals(SidecarTransport.Kept(SidecarTransport.Choice.USB, 5), h.transport)
        assertNull(SidecarProtocol.parseServerHello("""{"ok":true}""".toByteArray()).transport)
        assertNull(SidecarTransport.parse(JSONObject("""{"transport":"pombo"}""")))
        assertNull(SidecarTransport.parse(null))
    }

    @Test
    fun onlyANewerChoiceReplacesThisOne() {
        val mine = SidecarTransport.Kept(SidecarTransport.Choice.WIFI, 10)
        assertTrue(SidecarTransport.isNewer(SidecarTransport.Kept(SidecarTransport.Choice.USB, 11), mine))
        assertFalse(SidecarTransport.isNewer(SidecarTransport.Kept(SidecarTransport.Choice.USB, 10), mine))
        assertFalse(SidecarTransport.isNewer(SidecarTransport.Kept(SidecarTransport.Choice.USB, 9), mine))
    }
}
