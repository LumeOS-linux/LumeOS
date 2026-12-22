package com.lume.connect.remote

import com.lume.connect.connection.HomeAddress
import com.lume.connect.sidecar.SidecarAuth.hex
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.io.IOException
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder

class UniversalChannelTest {
    private val token = "lume-test-token"

    private fun reader(key: ByteArray, bytes: ByteArray) =
        UniversalChannel.Reader(key, DataInputStream(ByteArrayInputStream(bytes)))

    /** The same vectors are in `channel.rs`. */
    @Test
    fun proofsKeysAndRecordsAreTheDesktops() {
        val t = UniversalChannel.transcript(ByteArray(97) { 0x11 }, ByteArray(120) { 0x22 })
        val keys = UniversalChannel.derive(token, t, ByteArray(32) { 0x33 })
        val s = UniversalChannel.Sealer(keys.desktop)
        val ping = ByteBuffer.allocate(5).order(ByteOrder.LITTLE_ENDIAN).put(9).putInt(7).array()
        val rec = s.seal(byteArrayOf(4) + "olá".toByteArray()) + s.seal(ping)
        assertEquals("a9b9c41d4b22283fed61d7516cf803dcded98b3082370ab5b6ce6cd311004def", hex(t))
        assertEquals("2fbc35ea96f819233f2caa1705dd945cb66a421ff4e3ba68ad2ae10311d50023", hex(UniversalChannel.proof("device", token, t)))
        assertEquals("f19c5a0ab7f1f51846e4a1248be3de9117149f2a80cd1cd86ba3e16727bcb41e", hex(UniversalChannel.proof("desktop", token, t)))
        assertEquals("8512783b124fb05363e0b3e540aaee343013465494b650ca6a260a2e05030c8f", hex(keys.device))
        assertEquals("45e389e91418a79d6dd5ba1fa8b83afdc58ee05da134e68e6b57804eb630f24f", hex(keys.desktop))
        assertEquals(
            "0015e6fb7c54384c4a51af9e438570e4b3730271f19fea00157569ec7fb49bce2c3eda656409d1c4811a0b4d2007", hex(rec)
        )
        val r = reader(keys.desktop, rec)
        assertEquals(FromDesktop.Text("olá"), FromDesktop.decode(r.next()))
        assertEquals(FromDesktop.Ping(7), FromDesktop.decode(r.next()))
    }

    @Test
    fun aRecordReplayedChangedOrInTheClearEndsIt() {
        val k = ByteArray(32) { 5 }
        val s = UniversalChannel.Sealer(k)
        val a = s.seal(byteArrayOf(1))
        val b = s.seal(byteArrayOf(2))
        val r = reader(k, a + a)
        assertArrayEquals(byteArrayOf(1), r.next())
        assertThrows(IOException::class.java) { r.next() }
        assertThrows(IOException::class.java) { reader(k, b).next() }
        val bad = a.copyOf().also { it[it.size - 1] = (it.last().toInt() xor 1).toByte() }
        assertThrows(IOException::class.java) { reader(k, bad).next() }
        assertThrows(IOException::class.java) { reader(k, byteArrayOf(0, 20) + ByteArray(20)).next() }
    }

    /** Someone at the desktop's address who does not know the token. */
    @Test
    fun aListenerThatDoesNotKnowTheTokenIsRefusedAndLearnsNothing() {
        ServerSocket(0).use { srv ->
            val heard = java.io.ByteArrayOutputStream()
            val t = Thread {
                srv.accept().use { c ->
                    val i = DataInputStream(c.getInputStream())
                    i.readFully(ByteArray(5))
                    c.getOutputStream().write(UniversalChannel.MAGIC)
                    c.getOutputStream().write(byteArrayOf(0, 97) + ByteArray(32) + byteArrayOf(4) + ByteArray(64) { 1 })
                    val hello = ByteArray(i.readUnsignedShort()).also(i::readFully)
                    heard.write(hello)
                    c.getOutputStream().write(byteArrayOf(0, 32) + ByteArray(32))
                }
            }.apply { start() }
            Socket("127.0.0.1", srv.localPort).use { c ->
                assertThrows(UniversalChannel.Refused::class.java) {
                    UniversalChannel.dial(DataInputStream(c.getInputStream()), c.getOutputStream(), token, "phone", "S22")
                }
            }
            t.join()
            assertTrue(heard.size() > 0 && !heard.toString("ISO-8859-1").contains(token))
        }
    }

    @Test
    fun messagesAreReadAsTheDesktopWritesThem() {
        val p = ByteBuffer.allocate(12).order(ByteOrder.LITTLE_ENDIAN).put(3).putFloat(1.5f).putFloat(2399f).put(1).put(-3).put(2).array()
        assertEquals(FromDesktop.Pointer(1.5f, 2399f, 1, -3, 2), FromDesktop.decode(p))
        assertEquals(FromDesktop.Key(28, 3, true), FromDesktop.decode(byteArrayOf(5, 28, 0, 3, 1)))
        assertEquals(FromDesktop.HidClose(Which.KEYBOARD), FromDesktop.decode(byteArrayOf(8, 1)))
        for (junk in listOf(byteArrayOf(), byteArrayOf(3, 1), byteArrayOf(6, 9), byteArrayOf(8, -1), byteArrayOf(99)))
            assertNull(FromDesktop.decode(junk))
        assertEquals("81a005100cf902", hex(ToDesktop.status(1440, 3088, -7, Inject.HID)))
        // What was typed never shows in a log.
        assertTrue("senha" !in FromDesktop.Text("senha").toString())
    }

    @Test
    fun anAnnouncementNamesAddressesOrNone() {
        val h = UniversalHosts.parse("""{"host_ips":["192.168.0.102","evil.example"],"port":4786,"protocol":1}""")
        assertEquals(UniversalHosts.Hosts(listOf(at("192.168.0.102")), 4786), h)
        assertEquals(0, UniversalHosts.parse("""{"host_ips":[],"port":4786,"protocol":1}""")!!.hosts.size)
        assertNull(UniversalHosts.parse("""{"host_ips":["192.168.0.102"],"port":4786,"protocol":2}"""))
        assertNull(UniversalHosts.parse("x"))
    }

    @Test
    fun nothingIsDialledWithoutAKeyOfThePair() {
        // What a relay taken over can say: all of it well formed.
        val said = """{"host_ips":["192.168.0.102"],"port":4786,"protocol":1}"""
        assertNull(PairKey.load())
        assertNull(UniversalHosts.Target.of(said, PairKey.load()))
        assertNull(UniversalHosts.Target.of(said, ""))
        assertEquals(listOf(at("192.168.0.102")), UniversalHosts.Target.of(said, "k")!!.hosts)
    }

    private fun at(v4: String) = java.net.InetAddress.getByAddress(ByteArray(4) { v4.split('.')[it].toInt().toByte() })

    @Test
    fun onlyPrivateIpv4AddressesAreDialled() {
        for (a in listOf("10.0.0.1", "172.16.0.1", "172.31.255.254", "192.168.0.102", "10.255.255.254"))
            assertEquals(a, HomeAddress.of(a, tailnet = false)?.hostAddress)
        for (a in listOf(
            "8.8.8.8", "203.0.113.7", "172.15.0.1", "172.32.0.1", "192.169.0.1", "100.64.0.1", "100.85.137.118",
            "169.254.1.1", "127.0.0.1", "0.0.0.0", "224.0.0.1", "10.0.0.256", "10.0.0", "fd00::1", "fe80::1",
            "::ffff:10.0.0.1", "2001:db8::1", "evil.example", "10.0.0.1.evil.example", " 10.0.0.1", "",
            // Octal to some parsers, a name to others.
            "010.0.0.1", "192.168.01.1", "192.168.001.001", "10.0.0.00", "0x0a.0.0.1", "0x0a000001", "167772161", "10.1",
            "١٠.0.0.1", "10.0.0.+1", "10.0.0.-1", "10..0.1", "10.0.0.1.", "10.0.0.1\n", "10.0.0.1:4786",
            // Nobody has these.
            "10.0.0.0", "10.255.255.255", "172.16.0.0", "172.31.255.255", "192.168.0.0", "192.168.255.255",
        )) assertNull(a, HomeAddress.of(a, tailnet = false))
        assertEquals("100.85.137.118", HomeAddress.of("100.85.137.118", tailnet = true)?.hostAddress)
        for (a in listOf("100.63.0.1", "100.128.0.1", "100.64.0.0", "100.127.255.255", "8.8.8.8"))
            assertNull(a, HomeAddress.of(a, tailnet = true))
        val mixed = """{"host_ips":["203.0.113.7","100.64.0.1","fd00::1","010.0.0.1"],"port":4786,"protocol":1}"""
        assertNull(UniversalHosts.Target.of(mixed, "k"))
    }
}
