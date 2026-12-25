package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import kotlin.concurrent.thread

class SidecarStrangersTest {
    private var at = 0L
    private val strangers = SidecarStrangers { at }
    private val cable = SidecarTargets.USB_HOST
    private val home = "192.168.0.10"
    private val tailnet = "100.85.1.2"
    private val all = listOf(cable, home, tailnet)

    @Test
    fun theCableIsTriedWhateverFailedElsewhere() {
        for (host in listOf(home, tailnet)) {
            repeat(5) { strangers.failed(host) }
            strangers.refused(host, "no")
        }
        repeat(3) { assertEquals(listOf(cable), strangers.forTry(all)) }
        assertEquals(listOf(cable), strangers.without(all))
    }

    @Test
    fun anotherComputersCableIsLeftOutUntilItIsUnplugged() {
        strangers.refused(cable, "no")
        assertEquals(listOf(home, tailnet), strangers.forTry(all))
        strangers.forget(cable)
        assertEquals(all, strangers.forTry(all))
    }

    @Test
    fun oneThatBrokeIsTriedAgainAndThenGivesTheRelayOneTurn() {
        strangers.failed(home)
        assertEquals(all, strangers.forTry(all))
        strangers.failed(home)
        assertEquals("looked for over the relay all the same", all, strangers.without(all))
        assertEquals(listOf(cable, tailnet), strangers.forTry(all))
        assertEquals(all, strangers.forTry(all))
        strangers.failed(home)
        assertEquals(listOf(cable, tailnet), strangers.forTry(all))
        strangers.forget(home)
        strangers.failed(home)
        assertEquals(all, strangers.forTry(all))
    }

    @Test
    fun onlyTheOneThatRefusedIsLeftOutAndItsReasonIsKept() {
        strangers.refused(home, "Host com o protocolo 2")
        assertEquals(listOf(cable, tailnet), strangers.without(all))
        assertEquals("Host com o protocolo 2", strangers.why())
        at += SidecarStrangers.REFUSED_FOR_MS * 1_000_000L
        assertNull(strangers.why())
        assertEquals(all, strangers.without(all))
        // Gone from where it was, as in another network: at once.
        strangers.refused(home, "no")
        strangers.forget(home)
        assertEquals(all, strangers.forTry(all))
    }

    private fun speaks(serve: (Socket) -> Unit): Boolean {
        ServerSocket(0, 1, InetAddress.getLoopbackAddress()).use { ss ->
            thread(isDaemon = true) { runCatching { ss.accept().use(serve) } }
            return Socket(InetAddress.getLoopbackAddress(), ss.localPort).use { SidecarProtocol.speaks(it, 300) }
        }
    }

    @Test(timeout = 5_000)
    fun whatOnlyTakesTheConnectionIsNotTheDesktop() {
        assertTrue(speaks { it.getOutputStream().write("LMSC".toByteArray() + SidecarProtocol.VERSION); Thread.sleep(500) })
        assertFalse(speaks { it.getOutputStream().write("LMSC".toByteArray() + 2.toByte()); Thread.sleep(500) })
        assertFalse(speaks { })
        assertFalse(speaks { Thread.sleep(1_000) })
        assertFalse(speaks { it.getOutputStream().write("HTTP/1.1 302 Found\r\n".toByteArray()); Thread.sleep(500) })
    }
}
