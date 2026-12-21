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

    /**
     * An honest host of protocol 3, up to the sealed `ServerHello`; [change] may alter the hello
     * it read (as someone in the middle would) before drawing the keys. Then runs [after] with
     * the sealer of what it sends and the reader of what the app sends.
     */
    private fun honest(
        change: (ByteArray) -> ByteArray = { it },
        after: (DataInputStream, DataOutputStream, SidecarCipher.Sealer, SidecarCipher.Reader) -> Unit = { _, _, _, _ -> Thread.sleep(1_000) }
    ) = host { sock ->
        val inp = DataInputStream(sock.getInputStream())
        val out = DataOutputStream(sock.getOutputStream())
        inp.readFully(ByteArray(5))
        out.write(preamble(3))
        val sn = SidecarAuth.newNonce()
        SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_CHALLENGE, 0, JSONObject().put("nonce", sn).toString().toByteArray())
        out.flush()
        val helloBytes = change(SidecarProtocol.readFrame(inp).payload)
        val cn = JSONObject(String(helloBytes)).getJSONObject("auth").getString("nonce")
        SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_PROOF, 0,
            JSONObject().put("mac", SidecarAuth.serverMac(token, sn, cn, "video")).toString().toByteArray())
        val keys = SidecarCipher.derive(token, sn, cn, "video", helloBytes)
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

    /** F49: someone in the middle changes the hello (the MAC does not cover it): the keys differ and the app stops. */
    @Test(timeout = 5_000)
    fun a_hello_changed_on_the_way_is_caught_at_the_first_sealed_record() {
        val ss = honest(change = { b ->
            val j = JSONObject(String(b)); j.put("mode", "mirror"); j.toString().toByteArray()
        })
        val (s, r) = connect(ss, timeoutMs = 3_000)
        val msg = r.exceptionOrNull()?.message ?: ""
        assertTrue("message: $msg", msg.contains("alterado no caminho"))
        s.close(); ss.close()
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

    @Test
    fun the_proof_is_read_the_same_in_any_locale() {
        // R2-B1: lowercase(Locale.ROOT); hex has no dotted/dotless i, so this guards the call only.
        val sn = "11".repeat(32); val cn = "22".repeat(32)
        val mac = SidecarAuth.serverMac(token, sn, cn, "video")
        val before = java.util.Locale.getDefault()
        try {
            java.util.Locale.setDefault(java.util.Locale.forLanguageTag("tr-TR"))
            assertTrue(SidecarAuth.serverProved(token, sn, cn, "video", mac.uppercase()))
        } finally {
            java.util.Locale.setDefault(before)
        }
        try { SidecarProtocol.VERSION } catch (e: Throwable) { fail("SidecarProtocol does not load on the JVM: $e") }
    }
}
