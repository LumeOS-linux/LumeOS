package com.lume.connect.sidecar

import android.view.KeyEvent
import com.lume.connect.pair.P256
import org.json.JSONArray
import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.io.IOException
import java.net.Socket
import java.net.SocketException
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Binary wire protocol matching `crates/lume-sidecar/src/protocol.rs` (`LMSC` v3). Frames go in
 * the clear only up to the server's `AuthProof`; after it each one is sealed ([SidecarCipher]).
 */
object SidecarProtocol {
    val MAGIC = byteArrayOf('L'.code.toByte(), 'M'.code.toByte(), 'S'.code.toByte(), 'C'.code.toByte())
    /**
     * 3: the handshake of 2 (mutual challenge-response, [SidecarAuth]), then everything sealed
     * ([SidecarCipher]). 2 left the stream in the clear and 1 sent the token: both are refused.
     */
    const val VERSION: Byte = 3
    const val DEFAULT_PORT = 4785
    const val MAX_FRAME_BYTES = 16 * 1024 * 1024
    /** The frames before the host proved the token are small: no 16 MiB held for a stranger. */
    const val MAX_HANDSHAKE_FRAME_BYTES = 16 * 1024

    const val FLAG_VIDEO_KEYFRAME = 1 shl 0
    const val FLAG_VIDEO_CONFIG = 1 shl 1

    const val TYPE_CLIENT_HELLO: Byte = 0x01
    const val TYPE_SERVER_HELLO: Byte = 0x02
    const val TYPE_AUTH_CHALLENGE: Byte = 0x03
    const val TYPE_AUTH_PROOF: Byte = 0x04
    const val TYPE_VIDEO_AU: Byte = 0x10
    const val TYPE_REQUEST_KEYFRAME: Byte = 0x11
    const val TYPE_RESIZE_REQUEST: Byte = 0x12
    const val TYPE_TOUCH_FRAME: Byte = 0x20
    const val TYPE_STYLUS_EVENT: Byte = 0x21
    const val TYPE_POINTER_EVENT: Byte = 0x22
    const val TYPE_KEY_EVENT: Byte = 0x23
    const val TYPE_TEXT_COMMIT: Byte = 0x24
    const val TYPE_GESTURE_ACTION: Byte = 0x25
    const val TYPE_PING: Byte = 0x30
    const val TYPE_PONG: Byte = 0x31
    const val TYPE_BITRATE_CONTROL: Byte = 0x32
    const val TYPE_ACK: Byte = 0x33

    // TouchAction
    const val TOUCH_DOWN: Byte = 0
    const val TOUCH_MOVE: Byte = 1
    const val TOUCH_UP: Byte = 2
    const val TOUCH_CANCEL: Byte = 3

    // StylusAction
    const val STYLUS_HOVER_ENTER: Byte = 0
    const val STYLUS_HOVER_MOVE: Byte = 1
    const val STYLUS_HOVER_EXIT: Byte = 2
    const val STYLUS_DOWN: Byte = 3
    const val STYLUS_MOVE: Byte = 4
    const val STYLUS_UP: Byte = 5

    // StylusTool
    const val TOOL_PEN: Byte = 0
    const val TOOL_ERASER: Byte = 1

    // PointerKind
    const val PTR_REL_MOVE: Byte = 0
    const val PTR_ABS_MOVE: Byte = 1
    const val PTR_BUTTON_DOWN: Byte = 2
    const val PTR_BUTTON_UP: Byte = 3
    const val PTR_SCROLL: Byte = 4

    const val BTN_LEFT: Byte = 1
    const val BTN_RIGHT: Byte = 2
    const val BTN_MIDDLE: Byte = 3

    data class RawFrame(val type: Byte, val flags: Int, val payload: ByteArray)

    data class ServerHello(
        val ok: Boolean,
        val sessionId: String,
        val codec: String,
        val width: Int,
        val height: Int,
        val fps: Int,
        val scale: Float,
        val outputName: String,
        val error: String?,
        val transport: SidecarTransport.Kept? = null
    )

    data class TouchPointPacket(
        val slot: Int,
        val action: Byte,
        val xNorm: Int,
        val yNorm: Int,
        val pressure: Int,
        val major: Int,
        val trackingId: Int
    )

    data class StylusPacket(
        val action: Byte,
        val tool: Byte,
        val buttons: Byte,
        val xNorm: Int,
        val yNorm: Int,
        val pressure: Int,
        val tiltX: Int,
        val tiltY: Int,
        val distance: Int
    )

    fun writePreamble(out: DataOutputStream) {
        out.write(MAGIC)
        out.writeByte(VERSION.toInt())
    }

    fun readPreamble(input: DataInputStream) {
        val buf = ByteArray(5)
        try {
            input.readFully(buf)
        } catch (e: EOFException) {
            // A lume-sidecar of protocol 1 or 2 reads our preamble, refuses version 3 and closes
            // without a byte; so does a host too busy to take one more connection.
            throw ClosedAtPreamble(
                "O host fechou a conexão no handshake: se o lume-sidecar for antigo (protocolo 1 ou 2), atualize o lume-sidecar",
                e
            )
        }
        for (i in 0 until 4) {
            if (buf[i] != MAGIC[i]) throw IOException("Invalid LMSC stream magic")
        }
        val version = buf[4].toInt() and 0xff
        if (version != VERSION.toInt()) {
            throw SidecarRefused(
                when (version) {
                    1 -> "Host com o protocolo 1 do Sidecar: atualize o lume-sidecar"
                    2 -> "Host com o protocolo 2 do Sidecar (sem cifra): atualize o lume-sidecar"
                    else -> "Unsupported LMSC version $version"
                }
            )
        }
    }

    fun writeFrame(out: DataOutputStream, type: Byte, flags: Int, payload: ByteArray) {
        out.writeByte(type.toInt())
        out.writeInt(payload.size)
        out.writeInt(flags)
        if (payload.isNotEmpty()) {
            out.write(payload)
        }
    }

    fun readFrame(input: DataInputStream, max: Int = MAX_FRAME_BYTES): RawFrame {
        val hdr = ByteArray(9)
        input.readFully(hdr, 0, 9)
        val type = hdr[0]
        val len = ((hdr[1].toInt() and 0xff) shl 24) or
            ((hdr[2].toInt() and 0xff) shl 16) or
            ((hdr[3].toInt() and 0xff) shl 8) or
            (hdr[4].toInt() and 0xff)
        val flags = ((hdr[5].toInt() and 0xff) shl 24) or
            ((hdr[6].toInt() and 0xff) shl 16) or
            ((hdr[7].toInt() and 0xff) shl 8) or
            (hdr[8].toInt() and 0xff)
        if (len < 0 || len > minOf(max, MAX_FRAME_BYTES)) {
            throw IOException("Invalid frame length: $len")
        }
        val payload = ByteArray(len)
        if (len > 0) {
            input.readFully(payload)
        }
        return RawFrame(type, flags, payload)
    }

    /**
     * Zero-allocation reusable frame reader for the hot 60–120 fps video loop:
     * reads the 9-byte header in 1 syscall and reuses a growing payload buffer to avoid
     * 60/sec large-array GC pauses.
     */
    class ReusableFrameReader(initialCapacity: Int = 256 * 1024) {
        private val hdr = ByteArray(9)
        var type: Byte = 0
            private set
        var flags: Int = 0
            private set
        var length: Int = 0
            private set
        var buffer: ByteArray = ByteArray(initialCapacity)
            private set

        fun readNext(input: DataInputStream) {
            input.readFully(hdr, 0, 9)
            type = hdr[0]
            val len = ((hdr[1].toInt() and 0xff) shl 24) or
                ((hdr[2].toInt() and 0xff) shl 16) or
                ((hdr[3].toInt() and 0xff) shl 8) or
                (hdr[4].toInt() and 0xff)
            flags = ((hdr[5].toInt() and 0xff) shl 24) or
                ((hdr[6].toInt() and 0xff) shl 16) or
                ((hdr[7].toInt() and 0xff) shl 8) or
                (hdr[8].toInt() and 0xff)
            if (len < 0 || len > MAX_FRAME_BYTES) {
                throw IOException("Invalid frame length: $len")
            }
            if (len > buffer.size) {
                buffer = ByteArray(maxOf(len, buffer.size * 2))
            }
            if (len > 0) {
                input.readFully(buffer, 0, len)
            }
            length = len
        }
    }

    fun buildClientHelloJson(
        deviceId: String,
        deviceName: String,
        width: Int,
        height: Int,
        fps: Int,
        dpi: Int,
        bitrateKbps: Int,
        mode: String,
        placement: String,
        preferredCodecs: List<String> = listOf("hevc", "h264"),
        channel: String = "video",
        sessionId: String? = null,
        transport: SidecarTransport.Kept? = null
    ): JSONObject {
        val obj = JSONObject()
            .put("device_id", deviceId)
            .put("device_name", deviceName)
            .put("channel", channel)
            .put("width", width)
            .put("height", height)
            .put("fps", fps)
            .put("dpi", dpi)
            .put("bitrate_kbps", bitrateKbps)
            .put("mode", mode)
            .put("placement", placement)
            .put("preferred_codecs", JSONArray(preferredCodecs))
            // How long the app keeps coming back while the desktop asks the person ([ClosedWhileAsking]).
            // A desktop takes an app without the field for one that gives up sooner.
            .put("waits_s", SidecarClient.ASKED_FOR_MS / 1000)
        if (!sessionId.isNullOrBlank()) {
            obj.put("session_id", sessionId)
        }
        transport?.let { obj.put("transport", it.toJson()) }
        return obj
    }

    /**
     * The host refused, could not prove the token, speaks another protocol, or a sealed record did
     * not open (someone in the middle): connecting again would end the same way, so the app stops
     * and says why.
     */
    class SidecarRefused(message: String, cause: Throwable? = null) : IOException(message, cause)

    /**
     * The host closed before its preamble: an old lume-sidecar (protocol 1 or 2) does so for good,
     * a host too busy for one more connection for a moment, so it is not final on the first time.
     */
    class ClosedAtPreamble(message: String, cause: Throwable? = null) : IOException(message, cause)

    /**
     * The host proved the token and closed with no answer: it is asking the person there whether this
     * device may come in, and hangs up meanwhile. Coming back is how the answer is heard.
     */
    class ClosedWhileAsking(cause: Throwable) : IOException("O computador fechou antes de responder", cause)

    /** Whether connecting again can't help after [e] ([SidecarRefused], or a record that did not open). */
    fun isFinal(e: Throwable?): Boolean {
        var c = e
        var depth = 0
        while (c != null && depth < 8) {
            if (c is SidecarRefused || c is javax.crypto.AEADBadTagException) return true
            c = c.cause
            depth++
        }
        return false
    }

    /**
     * A connection after the handshake: the session's `ServerHello`, and the sealed halves of the
     * stream ([SidecarCipher]) that everything after it goes through.
     */
    class Secured(
        val hello: ServerHello,
        val sealer: SidecarCipher.Sealer,
        val reader: SidecarCipher.Reader
    )

    /**
     * Whether what answered on [sock] speaks the protocol: something that takes every connection
     * (the sign-in page of a public network, `adb` with nothing behind it) does not.
     */
    fun speaks(sock: Socket, timeoutMs: Int = 1_500): Boolean = try {
        sock.soTimeout = timeoutMs
        DataOutputStream(sock.getOutputStream()).run { writePreamble(this); flush() }
        readPreamble(DataInputStream(sock.getInputStream()))
        true
    } catch (e: IOException) {
        false
    }

    /** How long the whole handshake may take on a socket (see [handshakeOn]). */
    const val HANDSHAKE_TIMEOUT_MS = 6_000

    /**
     * [handshake] on [sock] with a read timeout for the handshake only: a listener that takes the
     * connection and sends nothing cannot hold the app. The stream after it has none again, since a
     * still screen sends no frame for minutes.
     */
    fun handshakeOn(
        sock: Socket,
        input: DataInputStream,
        output: DataOutputStream,
        token: String,
        hello: JSONObject,
        channel: String,
        timeoutMs: Int = HANDSHAKE_TIMEOUT_MS
    ): Secured = within(timeoutMs, { sock.soTimeout = it }) { handshake(input, output, token, hello, channel) }

    private fun within(timeoutMs: Int, wait: (Int) -> Unit, shake: () -> Secured): Secured {
        wait(timeoutMs)
        val reply = try {
            shake()
        } catch (e: SocketTimeoutException) {
            throw IOException("O host não respondeu ao handshake em ${timeoutMs / 1000.0} s", e)
        }
        wait(0)
        return reply
    }

    /** [handshake] at the relay: with the pair's key, never the token. */
    fun handshakeOn(
        way: SidecarRelay.Way,
        input: DataInputStream,
        output: DataOutputStream,
        hello: JSONObject,
        timeoutMs: Int = HANDSHAKE_TIMEOUT_MS
    ): Secured = within(timeoutMs, { way.timeoutMs = it }) { handshake(input, output, "", hello, "video", way.pair) }

    /**
     * Protocol 3 up to the session's `ServerHello`: the server proves it knows `token` before
     * anything else goes on (the token itself is never sent), and the keys of the sealed stream
     * come from the handshake. Throws when the host refuses, can't prove it, speaks another
     * protocol, or its first sealed record does not open (the hello was changed on the way).
     *
     * With [pair], over the relay, the token is not used at all ([SidecarAuth.relaySecret]).
     */
    fun handshake(
        input: DataInputStream,
        output: DataOutputStream,
        paired: String,
        hello: JSONObject,
        channel: String,
        pair: ByteArray? = null
    ): Secured {
        writePreamble(output)
        output.flush()
        readPreamble(input)
        val challenge = readFrame(input, MAX_HANDSHAKE_FRAME_BYTES)
        if (challenge.type != TYPE_AUTH_CHALLENGE) {
            throw IOException("Expected AuthChallenge, got ${challenge.type}")
        }
        val said = JSONObject(String(challenge.payload, Charsets.UTF_8))
        val serverNonce = said.optString("nonce", "")
        if (!SidecarAuth.isNonce(serverNonce)) throw IOException("Invalid AuthChallenge")
        val clientNonce = SidecarAuth.newNonce()
        val auth = JSONObject().put("nonce", clientNonce).put("mac", SidecarAuth.MAC_PLACEHOLDER)
        val token = if (pair == null) paired else {
            val ours = P256.ephemeral()
            val theirs = SidecarAuth.unhex(said.optString("point", "")) ?: ByteArray(0)
            val shared = ours.agree(theirs) ?: throw SidecarRefused("O computador precisa de uma versão nova do Sidecar")
            auth.put("point", SidecarAuth.hex(ours.public))
            SidecarAuth.relaySecret(pair, shared, theirs, ours.public)
        }
        hello.put("auth", auth)
        // The MACs cover the whole hello (with the placeholder), the keys these exact bytes: what
        // the server reads is what the client sent, or it is refused.
        val maced = hello.toString().toByteArray(Charsets.UTF_8)
        val digest = SidecarAuth.helloDigest(maced)
        val helloBytes = SidecarAuth.withMac(maced, SidecarAuth.clientMac(token, serverNonce, clientNonce, channel, digest))
        writeFrame(output, TYPE_CLIENT_HELLO, 0, helloBytes)
        output.flush()
        val proof = readFrame(input, MAX_HANDSHAKE_FRAME_BYTES)
        if (proof.type == TYPE_SERVER_HELLO) {
            val refused = parseServerHello(proof.payload)
            throw SidecarRefused(refused.error ?: "Host recusou a sessão")
        }
        if (proof.type != TYPE_AUTH_PROOF) throw IOException("Expected AuthProof, got ${proof.type}")
        val mac = JSONObject(String(proof.payload, Charsets.UTF_8)).optString("mac", "")
        if (!SidecarAuth.serverProved(token, serverNonce, clientNonce, channel, digest, mac)) {
            throw SidecarRefused("O host não provou que conhece o token: conexão recusada")
        }
        val keys = SidecarCipher.derive(token, serverNonce, clientNonce, channel, helloBytes)
        val reader = SidecarCipher.Reader(keys.server)
        val reply = try {
            reader.readFrame(input)
        } catch (e: IOException) {
            if (e.cause is javax.crypto.AEADBadTagException) {
                throw SidecarRefused("A sessão cifrada não confere: o handshake foi alterado no caminho. Conexão recusada", e)
            }
            if (e is EOFException || e is SocketException) throw ClosedWhileAsking(e)
            throw e
        }
        if (reply.type != TYPE_SERVER_HELLO) throw IOException("Expected ServerHello, got ${reply.type}")
        return Secured(parseServerHello(reply.payload), SidecarCipher.Sealer(keys.client), reader)
    }

    fun parseServerHello(payload: ByteArray): ServerHello {
        val j = JSONObject(String(payload, Charsets.UTF_8))
        return ServerHello(
            ok = j.optBoolean("ok", false),
            sessionId = j.optString("session_id", ""),
            codec = j.optString("codec", "h264"),
            width = j.optInt("width", 1920),
            height = j.optInt("height", 1080),
            fps = j.optInt("fps", 60),
            scale = j.optDouble("scale", 1.0).toFloat(),
            outputName = j.optString("output_name", ""),
            error = j.optString("error", "").ifBlank { null },
            transport = SidecarTransport.parse(j.optJSONObject("transport"))
        )
    }

    fun encodeTouchFrame(points: List<TouchPointPacket>): ByteArray {
        val count = points.size.coerceAtMost(10)
        val bb = ByteBuffer.allocate(1 + count * 14).order(ByteOrder.BIG_ENDIAN)
        bb.put(count.toByte())
        for (i in 0 until count) {
            val p = points[i]
            bb.put(p.slot.toByte())
            bb.put(p.action)
            bb.putShort(p.xNorm.coerceIn(0, 65535).toShort())
            bb.putShort(p.yNorm.coerceIn(0, 65535).toShort())
            bb.putShort(p.pressure.coerceIn(0, 4095).toShort())
            bb.putShort(p.major.coerceIn(0, 255).toShort())
            bb.putInt(p.trackingId)
        }
        return bb.array()
    }

    fun encodeStylusPacket(p: StylusPacket): ByteArray {
        val bb = ByteBuffer.allocate(16).order(ByteOrder.BIG_ENDIAN)
        bb.put(p.action)
        bb.put(p.tool)
        bb.put(p.buttons)
        bb.put(0)
        bb.putShort(p.xNorm.coerceIn(0, 65535).toShort())
        bb.putShort(p.yNorm.coerceIn(0, 65535).toShort())
        bb.putShort(p.pressure.coerceIn(0, 4095).toShort())
        bb.putShort(p.tiltX.coerceIn(-90, 90).toShort())
        bb.putShort(p.tiltY.coerceIn(-90, 90).toShort())
        bb.putShort(p.distance.coerceIn(0, 1024).toShort())
        return bb.array()
    }

    fun encodePointerPacket(
        kind: Byte,
        button: Byte = 0,
        x: Int = 0,
        y: Int = 0,
        scrollX: Int = 0,
        scrollY: Int = 0
    ): ByteArray {
        val bb = ByteBuffer.allocate(10).order(ByteOrder.BIG_ENDIAN)
        bb.put(kind)
        bb.put(button)
        bb.putShort(x.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort())
        bb.putShort(y.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort())
        bb.putShort(scrollX.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort())
        bb.putShort(scrollY.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort())
        return bb.array()
    }

    fun encodeKeyPacket(evdevCode: Int, pressed: Boolean, modifiers: Int = 0): ByteArray {
        val bb = ByteBuffer.allocate(4).order(ByteOrder.BIG_ENDIAN)
        bb.putShort(evdevCode.toShort())
        bb.put(if (pressed) 1 else 0)
        bb.put(modifiers.toByte())
        return bb.array()
    }

    fun encodePing(tsUs: Long): ByteArray {
        return ByteBuffer.allocate(8).order(ByteOrder.BIG_ENDIAN).putLong(tsUs).array()
    }
}

/**
 * Standard Linux evdev keycodes (`<linux/input-event-codes.h>`) used by `lume-sidecar`.
 */
object EvdevKey {
    const val KEY_ESC = 1
    const val KEY_1 = 2
    const val KEY_2 = 3
    const val KEY_3 = 4
    const val KEY_4 = 5
    const val KEY_5 = 6
    const val KEY_6 = 7
    const val KEY_7 = 8
    const val KEY_8 = 9
    const val KEY_9 = 10
    const val KEY_0 = 11
    const val KEY_MINUS = 12
    const val KEY_EQUAL = 13
    const val KEY_BACKSPACE = 14
    const val KEY_TAB = 15
    const val KEY_Q = 16
    const val KEY_W = 17
    const val KEY_E = 18
    const val KEY_R = 19
    const val KEY_T = 20
    const val KEY_Y = 21
    const val KEY_U = 22
    const val KEY_I = 23
    const val KEY_O = 24
    const val KEY_P = 25
    const val KEY_LEFTBRACE = 26
    const val KEY_RIGHTBRACE = 27
    const val KEY_ENTER = 28
    const val KEY_LEFTCTRL = 29
    const val KEY_A = 30
    const val KEY_S = 31
    const val KEY_D = 32
    const val KEY_F = 33
    const val KEY_G = 34
    const val KEY_H = 35
    const val KEY_J = 36
    const val KEY_K = 37
    const val KEY_L = 38
    const val KEY_SEMICOLON = 39
    const val KEY_APOSTROPHE = 40
    const val KEY_GRAVE = 41
    const val KEY_LEFTSHIFT = 42
    const val KEY_BACKSLASH = 43
    const val KEY_Z = 44
    const val KEY_X = 45
    const val KEY_C = 46
    const val KEY_V = 47
    const val KEY_B = 48
    const val KEY_N = 49
    const val KEY_M = 50
    const val KEY_COMMA = 51
    const val KEY_DOT = 52
    const val KEY_SLASH = 53
    const val KEY_RIGHTSHIFT = 54
    const val KEY_LEFTALT = 56
    const val KEY_SPACE = 57
    const val KEY_CAPSLOCK = 58
    const val KEY_F1 = 59
    const val KEY_F2 = 60
    const val KEY_F3 = 61
    const val KEY_F4 = 62
    const val KEY_F5 = 63
    const val KEY_F6 = 64
    const val KEY_F7 = 65
    const val KEY_F8 = 66
    const val KEY_F9 = 67
    const val KEY_F10 = 68
    const val KEY_F11 = 87
    const val KEY_F12 = 88
    const val KEY_HOME = 102
    const val KEY_UP = 103
    const val KEY_PAGEUP = 104
    const val KEY_LEFT = 105
    const val KEY_RIGHT = 106
    const val KEY_END = 107
    const val KEY_DOWN = 108
    const val KEY_PAGEDOWN = 109
    const val KEY_DELETE = 111
    const val KEY_LEFTMETA = 125
    const val KEY_RIGHTCTRL = 97
    const val KEY_RIGHTALT = 100
    const val KEY_RIGHTMETA = 126
    const val KEY_COMPOSE = 127
    const val KEY_INSERT = 110
    const val KEY_SYSRQ = 99
    const val KEY_SCROLLLOCK = 70
    const val KEY_PAUSE = 119
    const val KEY_NUMLOCK = 69

    fun fromAndroidKeyCode(keyCode: Int): Int? = when (keyCode) {
        KeyEvent.KEYCODE_ESCAPE -> KEY_ESC
        KeyEvent.KEYCODE_1 -> KEY_1
        KeyEvent.KEYCODE_2 -> KEY_2
        KeyEvent.KEYCODE_3 -> KEY_3
        KeyEvent.KEYCODE_4 -> KEY_4
        KeyEvent.KEYCODE_5 -> KEY_5
        KeyEvent.KEYCODE_6 -> KEY_6
        KeyEvent.KEYCODE_7 -> KEY_7
        KeyEvent.KEYCODE_8 -> KEY_8
        KeyEvent.KEYCODE_9 -> KEY_9
        KeyEvent.KEYCODE_0 -> KEY_0
        KeyEvent.KEYCODE_MINUS -> KEY_MINUS
        KeyEvent.KEYCODE_EQUALS -> KEY_EQUAL
        KeyEvent.KEYCODE_DEL -> KEY_BACKSPACE
        KeyEvent.KEYCODE_TAB -> KEY_TAB
        KeyEvent.KEYCODE_Q -> KEY_Q
        KeyEvent.KEYCODE_W -> KEY_W
        KeyEvent.KEYCODE_E -> KEY_E
        KeyEvent.KEYCODE_R -> KEY_R
        KeyEvent.KEYCODE_T -> KEY_T
        KeyEvent.KEYCODE_Y -> KEY_Y
        KeyEvent.KEYCODE_U -> KEY_U
        KeyEvent.KEYCODE_I -> KEY_I
        KeyEvent.KEYCODE_O -> KEY_O
        KeyEvent.KEYCODE_P -> KEY_P
        KeyEvent.KEYCODE_LEFT_BRACKET -> KEY_LEFTBRACE
        KeyEvent.KEYCODE_RIGHT_BRACKET -> KEY_RIGHTBRACE
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> KEY_ENTER
        KeyEvent.KEYCODE_CTRL_LEFT -> KEY_LEFTCTRL
        KeyEvent.KEYCODE_CTRL_RIGHT -> KEY_RIGHTCTRL
        KeyEvent.KEYCODE_A -> KEY_A
        KeyEvent.KEYCODE_S -> KEY_S
        KeyEvent.KEYCODE_D -> KEY_D
        KeyEvent.KEYCODE_F -> KEY_F
        KeyEvent.KEYCODE_G -> KEY_G
        KeyEvent.KEYCODE_H -> KEY_H
        KeyEvent.KEYCODE_J -> KEY_J
        KeyEvent.KEYCODE_K -> KEY_K
        KeyEvent.KEYCODE_L -> KEY_L
        KeyEvent.KEYCODE_SEMICOLON -> KEY_SEMICOLON
        KeyEvent.KEYCODE_APOSTROPHE -> KEY_APOSTROPHE
        KeyEvent.KEYCODE_GRAVE -> KEY_GRAVE
        KeyEvent.KEYCODE_SHIFT_LEFT -> KEY_LEFTSHIFT
        KeyEvent.KEYCODE_SHIFT_RIGHT -> KEY_RIGHTSHIFT
        KeyEvent.KEYCODE_BACKSLASH -> KEY_BACKSLASH
        KeyEvent.KEYCODE_Z -> KEY_Z
        KeyEvent.KEYCODE_X -> KEY_X
        KeyEvent.KEYCODE_C -> KEY_C
        KeyEvent.KEYCODE_V -> KEY_V
        KeyEvent.KEYCODE_B -> KEY_B
        KeyEvent.KEYCODE_N -> KEY_N
        KeyEvent.KEYCODE_M -> KEY_M
        KeyEvent.KEYCODE_COMMA -> KEY_COMMA
        KeyEvent.KEYCODE_PERIOD -> KEY_DOT
        KeyEvent.KEYCODE_SLASH -> KEY_SLASH
        KeyEvent.KEYCODE_ALT_LEFT -> KEY_LEFTALT
        // AltGr on ABNT2/ISO layouts: the right Alt is its own key.
        KeyEvent.KEYCODE_ALT_RIGHT -> KEY_RIGHTALT
        KeyEvent.KEYCODE_SPACE -> KEY_SPACE
        KeyEvent.KEYCODE_CAPS_LOCK -> KEY_CAPSLOCK
        KeyEvent.KEYCODE_F1 -> KEY_F1
        KeyEvent.KEYCODE_F2 -> KEY_F2
        KeyEvent.KEYCODE_F3 -> KEY_F3
        KeyEvent.KEYCODE_F4 -> KEY_F4
        KeyEvent.KEYCODE_F5 -> KEY_F5
        KeyEvent.KEYCODE_F6 -> KEY_F6
        KeyEvent.KEYCODE_F7 -> KEY_F7
        KeyEvent.KEYCODE_F8 -> KEY_F8
        KeyEvent.KEYCODE_F9 -> KEY_F9
        KeyEvent.KEYCODE_F10 -> KEY_F10
        KeyEvent.KEYCODE_F11 -> KEY_F11
        KeyEvent.KEYCODE_F12 -> KEY_F12
        KeyEvent.KEYCODE_MOVE_HOME -> KEY_HOME
        KeyEvent.KEYCODE_DPAD_UP -> KEY_UP
        KeyEvent.KEYCODE_PAGE_UP -> KEY_PAGEUP
        KeyEvent.KEYCODE_DPAD_LEFT -> KEY_LEFT
        KeyEvent.KEYCODE_DPAD_RIGHT -> KEY_RIGHT
        KeyEvent.KEYCODE_MOVE_END -> KEY_END
        KeyEvent.KEYCODE_DPAD_DOWN -> KEY_DOWN
        KeyEvent.KEYCODE_PAGE_DOWN -> KEY_PAGEDOWN
        KeyEvent.KEYCODE_FORWARD_DEL -> KEY_DELETE
        KeyEvent.KEYCODE_META_LEFT -> KEY_LEFTMETA
        KeyEvent.KEYCODE_META_RIGHT -> KEY_RIGHTMETA
        KeyEvent.KEYCODE_MENU -> KEY_COMPOSE
        KeyEvent.KEYCODE_INSERT -> KEY_INSERT
        KeyEvent.KEYCODE_SYSRQ -> KEY_SYSRQ
        KeyEvent.KEYCODE_SCROLL_LOCK -> KEY_SCROLLLOCK
        KeyEvent.KEYCODE_BREAK -> KEY_PAUSE
        KeyEvent.KEYCODE_NUM_LOCK -> KEY_NUMLOCK
        else -> null
    }
}
