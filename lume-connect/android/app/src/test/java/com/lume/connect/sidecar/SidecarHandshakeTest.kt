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
    private fun connect(ss: ServerSocket, timeoutMs: Int = 300): Pair<Socket, Result<SidecarProtocol.ServerHello>> {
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

    @Test(timeout = 5_000)
    fun after_the_handshake_the_stream_has_no_timeout_again() {
        // R2-M1: the video of a still screen may send nothing for minutes.
        val ss = host { sock ->
            val inp = DataInputStream(sock.getInputStream())
            val out = DataOutputStream(sock.getOutputStream())
            inp.readFully(ByteArray(5))
            out.write(preamble(2))
            val sn = SidecarAuth.newNonce()
            SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_CHALLENGE, 0, JSONObject().put("nonce", sn).toString().toByteArray())
            out.flush()
            val hello = JSONObject(String(SidecarProtocol.readFrame(inp).payload))
            val cn = hello.getJSONObject("auth").getString("nonce")
            SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_AUTH_PROOF, 0,
                JSONObject().put("mac", SidecarAuth.serverMac(token, sn, cn, "video")).toString().toByteArray())
            SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_SERVER_HELLO, 0, JSONObject().put("ok", true).toString().toByteArray())
            out.flush()
            Thread.sleep(1_000)
        }
        val (s, r) = connect(ss, timeoutMs = 3_000)
        assertTrue("handshake: ${r.exceptionOrNull()}", r.getOrThrow().ok)
        assertEquals(0, s.soTimeout)
        s.close(); ss.close()
    }

    @Test(timeout = 5_000)
    fun a_host_of_protocol_1_that_just_closes_says_to_update_the_lume_sidecar() {
        // R2-M2: the real lume-sidecar 1 (63ed8e6) reads LMSC 2, refuses it and closes with no byte.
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
