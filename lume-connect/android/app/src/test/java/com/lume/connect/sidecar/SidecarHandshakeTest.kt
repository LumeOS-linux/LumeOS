package com.lume.connect.sidecar

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import kotlin.concurrent.thread

/** The app's side of the handshake against fake hosts on loopback (R-F25e 2nd round, R2-M1/M2/B1). */
class SidecarHandshakeTest {
    private val token = "lume-test-token"

    /** A host on loopback that runs [serve] on the one connection it takes. */
    private fun host(serve: (Socket) -> Unit): ServerSocket {
        val ss = ServerSocket(0, 1, InetAddress.getLoopbackAddress())
        thread(isDaemon = true) {
            runCatching { ss.accept().use { serve(it) } }
        }
        return ss
    }

    /** Connects and runs the app's handshake; returns the socket (for its timeout) and the outcome. */
    private fun connect(ss: ServerSocket, timeoutMs: Int = 300): Pair<Socket, Result<SidecarProtocol.Secured>> {
        val s = Socket(InetAddress.getLoopbackAddress(), ss.localPort)
        val hello = JSONObject().put("device_id", "t").put("channel", "video")
        val r = runCatching {
            SidecarProtocol.handshakeOn(
                s, DataInputStream(s.getInputStream()), DataOutputStream(s.getOutputStream()),
                token, hello, "video", timeoutMs
            )
        }
        return s to r
    }

    private fun preamble(version: Int) = byteArrayOf('L'.code.toByte(), 'M'.code.toByte(), 'S'.code.toByte(), 'C'.code.toByte(), version.toByte())

    @Test(timeout = 5_000)
    fun a_host_that_takes_the_connection_and_says_nothing_does_not_hold_the_app() {
        // R2-M1: before, soTimeout stayed 0 during the handshake and this hung for good.
        val ss = host { Thread.sleep(4_000) }
        val t0 = System.nanoTime()
        val (s, r) = connect(ss, timeoutMs = 300)
        val ms = (System.nanoTime() - t0) / 1_000_000
        assertTrue("the handshake failed", r.isFailure)
        assertTrue("it took ${ms} ms", ms < 2_000)
        assertTrue(r.exceptionOrNull()!!.message!!.contains("não respondeu ao handshake"))
        s.close(); ss.close()
    }

    /** What the MACs cover of a hello as sent: the MAC back to the placeholder. */
    private fun digestOf(sent: ByteArray): String {
        val mac = JSONObject(String(sent)).getJSONObject("auth").getString("mac")
        return SidecarAuth.helloDigest(String(sent).replace("\"$mac\"", "\"${SidecarAuth.MAC_PLACEHOLDER}\"").toByteArray())
    }

    /**
     * An honest host of protocol 3, up to the sealed `ServerHello`: it checks the app's MAC over
     * the whole hello and proves its own. [change] alters the hello only where the keys are drawn
     * (someone in the middle the MAC did not see). Then runs [after] with the sealer of what it
     * sends and the reader of what the app sends.
     */
    private fun honest(
        change: (ByteArray) -> ByteArray = { it },
        answers: Boolean = true,
        after: (DataInputStream, DataOutputStream, SidecarCipher.Sealer, SidecarCipher.Reader) -> Unit = { _, _, _, _ -> Thread.sleep(1_000) }
    ) = host { sock ->
        val inp = DataInputStream(sock.getInputStream())
        val out = DataOutputStream(sock.getOutputStream())
        inp.readFully(ByteArray(5))
        out.write(preamble(3))
        val sn = SidecarAuth.newNonce()
        SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_CHALLENGE, 0, JSONObject().put("nonce", sn).toString().toByteArray())
        out.flush()
        val sent = SidecarProtocol.readFrame(inp).payload
        val auth = JSONObject(String(sent)).getJSONObject("auth")
        val cn = auth.getString("nonce")
        val digest = digestOf(sent)
        if (auth.getString("mac") != SidecarAuth.clientMac(token, sn, cn, "video", digest)) {
            SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_SERVER_HELLO, 0, """{"ok":false,"error":"bad mac"}""".toByteArray())
            out.flush()
            return@host
        }
        SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_PROOF, 0,
            JSONObject().put("mac", SidecarAuth.serverMac(token, sn, cn, "video", digest)).toString().toByteArray())
        if (!answers) {
            out.flush()
            return@host
        }
        val keys = SidecarCipher.derive(token, sn, cn, "video", change(sent))
        val sealer = SidecarCipher.Sealer(keys.server)
        sealer.write(out, SidecarProtocol.TYPE_SERVER_HELLO, 0, JSONObject().put("ok", true).put("output_name", "HEADLESS-7").toString().toByteArray())
        out.flush()
        after(inp, out, sealer, SidecarCipher.Reader(keys.client))
    }

    @Test(timeout = 5_000)
    fun after_the_handshake_the_stream_has_no_timeout_again() {
        // R2-M1: the video of a still screen may send nothing for minutes.
        val ss = honest()
        val (s, r) = connect(ss, timeoutMs = 3_000)
        assertTrue("handshake: ${r.exceptionOrNull()}", r.getOrThrow().hello.ok)
        assertEquals("HEADLESS-7", r.getOrThrow().hello.outputName)
        assertEquals(0, s.soTimeout)
        s.close(); ss.close()
    }

    /** F49: after the proof both directions are sealed, each with its own key. */
    @Test(timeout = 5_000)
    fun after_the_proof_both_directions_are_sealed() {
        val got = java.util.concurrent.LinkedBlockingQueue<String>()
        val ss = honest(after = { inp, out, sealer, reader ->
            got.put(String(reader.readFrame(inp).payload))
            sealer.write(out, SidecarProtocol.TYPE_PONG, 0, "pong".toByteArray())
            out.flush()
            Thread.sleep(500)
        })
        val (s, r) = connect(ss, timeoutMs = 3_000)
        val sec = r.getOrThrow()
        val out = DataOutputStream(s.getOutputStream())
        sec.sealer.write(out, SidecarProtocol.TYPE_TEXT_COMMIT, 0, "olá".toByteArray())
        out.flush()
        assertEquals("olá", got.poll(2, java.util.concurrent.TimeUnit.SECONDS))
        val f = sec.reader.readFrame(DataInputStream(s.getInputStream()))
        assertEquals(SidecarProtocol.TYPE_PONG, f.type)
        s.close(); ss.close()
    }

    /** F49: keys drawn from another hello than the app's: the first sealed record does not open, and that is final. */
    @Test(timeout = 5_000)
    fun a_hello_changed_on_the_way_is_caught_at_the_first_sealed_record() {
        val ss = honest(change = { b ->
            val j = JSONObject(String(b)); j.put("mode", "mirror"); j.toString().toByteArray()
        })
        val (s, r) = connect(ss, timeoutMs = 3_000)
        val msg = r.exceptionOrNull()?.message ?: ""
        assertTrue("message: $msg", msg.contains("alterado no caminho"))
        assertTrue(SidecarProtocol.isFinal(r.exceptionOrNull()))
        s.close(); ss.close()
    }

    /** Up to the challenge, as a host; then [then] with the server nonce. */
    private fun challenging(then: (DataInputStream, DataOutputStream, String) -> Unit) = host { sock ->
        val inp = DataInputStream(sock.getInputStream())
        val out = DataOutputStream(sock.getOutputStream())
        inp.readFully(ByteArray(5))
        out.write(preamble(3))
        val sn = SidecarAuth.newNonce()
        SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_CHALLENGE, 0, JSONObject().put("nonce", sn).toString().toByteArray())
        out.flush()
        then(inp, out, sn)
    }

    /** R-F49 6: a host that does not know the token (a proof that is not one) is refused for good. */
    @Test(timeout = 5_000)
    fun a_host_with_a_wrong_proof_is_refused_for_good() {
        val ss = challenging { inp, out, sn ->
            val sent = SidecarProtocol.readFrame(inp).payload
            val cn = JSONObject(String(sent)).getJSONObject("auth").getString("nonce")
            SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_PROOF, 0,
                JSONObject().put("mac", SidecarAuth.serverMac("guess", sn, cn, "video", digestOf(sent))).toString().toByteArray())
            out.flush(); Thread.sleep(500)
        }
        val (s, r) = connect(ss, timeoutMs = 3_000)
        val e = r.exceptionOrNull()
        assertTrue("got $e", e is SidecarProtocol.SidecarRefused && e.message!!.contains("não provou"))
        assertTrue(SidecarProtocol.isFinal(e))
        s.close(); ss.close()
    }

    /** R-F49 6: the host refuses (a wrong token on our side): final, with the host's reason. */
    @Test(timeout = 5_000)
    fun a_refusal_of_the_host_is_final() {
        val ss = challenging { inp, out, _ ->
            SidecarProtocol.readFrame(inp)
            SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_SERVER_HELLO, 0, """{"ok":false,"error":"authentication failed"}""".toByteArray())
            out.flush(); Thread.sleep(500)
        }
        val (s, r) = connect(ss, timeoutMs = 3_000)
        val e = r.exceptionOrNull()
        assertTrue("got $e", e is SidecarProtocol.SidecarRefused && e.message == "authentication failed")
        assertTrue(SidecarProtocol.isFinal(e))
        s.close(); ss.close()
    }

    /** R-F49 6: before the proof, a frame that says it is big is refused from its header. */
    @Test(timeout = 5_000)
    fun a_big_frame_before_the_proof_is_refused_unread() {
        val ss = host { sock ->
            DataInputStream(sock.getInputStream()).readFully(ByteArray(5))
            val out = DataOutputStream(sock.getOutputStream())
            out.write(preamble(3))
            out.writeByte(SidecarProtocol.TYPE_AUTH_CHALLENGE.toInt()); out.writeInt(8 * 1024 * 1024); out.writeInt(0)
            out.flush(); Thread.sleep(500)
        }
        val (s, r) = connect(ss, timeoutMs = 3_000)
        val msg = r.exceptionOrNull()?.message ?: ""
        assertTrue("message: $msg", msg.contains("Invalid frame length"))
        s.close(); ss.close()
    }

    /** It proved the token and hung up: the person there is being asked. Not a refusal, nor a host gone. */
    @Test(timeout = 5_000)
    fun a_host_that_proves_itself_and_closes_is_asking() {
        val ss = honest(answers = false)
        val (s, r) = connect(ss, timeoutMs = 3_000)
        assertTrue("${r.exceptionOrNull()}", r.exceptionOrNull() is SidecarProtocol.ClosedWhileAsking)
        assertFalse(SidecarProtocol.isFinal(r.exceptionOrNull()))
        s.close(); ss.close()
        // Before the proof it is not: anybody on the port could keep the app there.
        val any = host { sock ->
            DataInputStream(sock.getInputStream()).readFully(ByteArray(5))
            sock.getOutputStream().write(preamble(3)); sock.getOutputStream().flush()
        }
        val (s2, r2) = connect(any)
        assertTrue(r2.isFailure)
        assertFalse(r2.exceptionOrNull() is SidecarProtocol.ClosedWhileAsking)
        s2.close(); any.close()
        assertEquals(60_000L, SidecarClient.limitMs(everConnected = false, asked = true))
        assertEquals(15_000L, SidecarClient.limitMs(everConnected = false, asked = false))
        assertEquals(60, SidecarProtocol.buildClientHelloJson("t", "T", 1, 1, 60, 1, 1, "extend", "right").getInt("waits_s"))
    }

    /** F49: a host of protocol 2 would stream in the clear: the app does not go on. */
    @Test(timeout = 5_000)
    fun a_host_of_protocol_2_is_told_to_update() {
        val ss = host { sock ->
            DataInputStream(sock.getInputStream()).readFully(ByteArray(5))
            sock.getOutputStream().write(preamble(2)); sock.getOutputStream().flush(); Thread.sleep(500)
        }
        val (s, r) = connect(ss)
        val msg = r.exceptionOrNull()?.message ?: ""
        assertTrue("message: $msg", msg.contains("protocolo 2") && msg.contains("atualize o lume-sidecar"))
        assertTrue("a version that is not ours is final", SidecarProtocol.isFinal(r.exceptionOrNull()))
        s.close(); ss.close()
    }

    @Test(timeout = 5_000)
    fun a_host_of_protocol_1_that_just_closes_says_to_update_the_lume_sidecar() {
        // R2-M2: the real lume-sidecar 1 (63ed8e6) reads our preamble, refuses it and closes with no byte
        // (as a lume-sidecar 2 does with LMSC 3).
        val ss = host { sock -> DataInputStream(sock.getInputStream()).readFully(ByteArray(5)) }
        val (s, r) = connect(ss)
        val msg = r.exceptionOrNull()?.message
        assertTrue("message: $msg", msg != null && msg.contains("atualize o lume-sidecar"))
        // Also what a host too busy for one more connection does: not final the first time.
        assertTrue(r.exceptionOrNull() is SidecarProtocol.ClosedAtPreamble)
        assertFalse(SidecarProtocol.isFinal(r.exceptionOrNull()))
        s.close(); ss.close()
    }

    @Test(timeout = 5_000)
    fun a_version_byte_above_127_is_not_read_as_negative() {
        // R2-B1: buf[4] is a signed Byte; 0xFF read as -1 said "protocolo -1 ... atualize".
        val ss = host { sock ->
            DataInputStream(sock.getInputStream()).readFully(ByteArray(5))
            sock.getOutputStream().write(preamble(0xff)); sock.getOutputStream().flush(); Thread.sleep(500)
        }
        val (s, r) = connect(ss)
        val msg = r.exceptionOrNull()?.message ?: ""
        assertTrue("message: $msg", msg.contains("255"))
        assertFalse("message: $msg", msg.contains("-1") || msg.contains("atualize"))
        s.close(); ss.close()
    }

    /** R-F49 2: what is final is found also wrapped (an AEAD failure inside an IOException). */
    @Test
    fun what_is_final_is_found_through_causes() {
        assertTrue(SidecarProtocol.isFinal(IOException("x", IOException("y", javax.crypto.AEADBadTagException()))))
        assertTrue(SidecarProtocol.isFinal(SidecarProtocol.SidecarRefused("no")))
        assertFalse(SidecarProtocol.isFinal(IOException("Socket closed")))
        assertFalse(SidecarProtocol.isFinal(java.net.SocketTimeoutException()))
        assertFalse(SidecarProtocol.isFinal(null))
    }

    @Test
    fun the_proof_is_read_the_same_in_any_locale() {
        // R2-B1: lowercase(Locale.ROOT); hex has no dotted/dotless i, so this guards the call only.
        val sn = "11".repeat(32); val cn = "22".repeat(32)
        val d = "33".repeat(32)
        val mac = SidecarAuth.serverMac(token, sn, cn, "video", d)
        val before = java.util.Locale.getDefault()
        try {
            java.util.Locale.setDefault(java.util.Locale.forLanguageTag("tr-TR"))
            assertTrue(SidecarAuth.serverProved(token, sn, cn, "video", d, mac.uppercase()))
        } finally {
            java.util.Locale.setDefault(before)
        }
        try { SidecarProtocol.VERSION } catch (e: Throwable) { fail("SidecarProtocol does not load on the JVM: $e") }
    }
}
