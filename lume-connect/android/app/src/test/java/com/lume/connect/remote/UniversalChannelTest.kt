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
    private val key = ByteArray(32) { it.toByte() }

    private fun reader(key: ByteArray, bytes: ByteArray) =
        UniversalChannel.Reader(key, DataInputStream(ByteArrayInputStream(bytes)))

    /** The same vectors are in `channel.rs`. */
    @Test
    fun proofsKeysAndRecordsAreTheDesktops() {
        val t = UniversalChannel.transcript(ByteArray(97) { 0x11 }, ByteArray(120) { 0x22 })
        val keys = UniversalChannel.derive(key, t, ByteArray(32) { 0x33 })
        val s = UniversalChannel.Sealer(keys.desktop)
        val ping = ByteBuffer.allocate(5).order(ByteOrder.LITTLE_ENDIAN).put(9).putInt(7).array()
        val rec = s.seal(byteArrayOf(4) + "olá".toByteArray()) + s.seal(ping)
        assertEquals("37d2d0ad79c54292731edaacaa0a710290847997b93d7654a80dbfc8a3d22b51", hex(t))
        assertEquals("2cb5987a31532958524683ce433dc6b2606a22d231c7ec931d5091d92b4d3677", hex(UniversalChannel.proof("device", key, t)))
        assertEquals("137a31bb90b39af5c233e2510b8b967cc168e31ba59cd56f98ece0f93a30bc37", hex(UniversalChannel.proof("desktop", key, t)))
        assertEquals("92ce601f0620ceddbe4638527dd571864ddd7a8fb930b8cdd1608a3df0ab4e52", hex(keys.device))
        assertEquals("e476014df67465ef4792d8a7d97a6a37d300c74696e32d48ed1c57a34a287524", hex(keys.desktop))
        assertEquals(
            "0015d43f8a950b4b671da7ebd478622b6b57cbaf5a53a100153a14a796745eca7007da74712339497c9021fd0a44", hex(rec)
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

    /** Someone at the desktop's address who does not know the key. */
    @Test
    fun aListenerThatDoesNotKnowTheKeyIsRefusedAndLearnsNothing() {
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
                    UniversalChannel.dial(DataInputStream(c.getInputStream()), c.getOutputStream(), key, "phone", "S22")
                }
            }
            t.join()
            assertTrue(heard.size() > 0 && !heard.toString("ISO-8859-1").contains(String(key, Charsets.ISO_8859_1)))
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
        val h = UniversalHosts.parse("""{"host_ips":["192.168.0.102","evil.example"],"port":4786,"protocol":2}""")
        assertEquals(UniversalHosts.Hosts(listOf(at("192.168.0.102")), 4786), h)
        assertEquals(0, UniversalHosts.parse("""{"host_ips":[],"port":4786,"protocol":2}""")!!.hosts.size)
        assertNull(UniversalHosts.parse("""{"host_ips":["192.168.0.102"],"port":4786,"protocol":1}"""))
        assertNull(UniversalHosts.parse("x"))
    }

    @Test
    fun nothingIsDialledWithoutAKeyOfThePair() {
        // What a relay taken over can say: all of it well formed.
        val said = """{"host_ips":["192.168.0.102"],"port":4786,"protocol":2}"""
        assertNull(UniversalHosts.Target.of(said, null))
        assertEquals(listOf(at("192.168.0.102")), UniversalHosts.Target.of(said, key)!!.hosts)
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
        assertEquals(listOf(true, false), listOf("100.85.137.118", "192.168.0.102").map { HomeAddress.isTailnet(at(it)) })
        val mixed = """{"host_ips":["203.0.113.7","100.64.0.1","fd00::1","010.0.0.1"],"port":4786,"protocol":2}"""
        // Of these only the tailnet's own is one lumed may say, and it says it only when asked to serve there.
        assertEquals(listOf(at("100.64.0.1")), UniversalHosts.Target.of(mixed, key)!!.hosts)
    }
}
