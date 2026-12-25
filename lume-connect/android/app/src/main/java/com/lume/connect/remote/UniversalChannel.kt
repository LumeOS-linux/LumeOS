package com.lume.connect.remote

import com.lume.connect.sidecar.SidecarAuth
import com.lume.connect.sidecar.SidecarCipher
import org.json.JSONObject
import java.io.DataInputStream
import java.io.IOException
import java.io.OutputStream
import java.math.BigInteger
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import java.security.spec.ECPoint
import java.security.spec.ECPublicKeySpec
import javax.crypto.Cipher
import javax.crypto.KeyAgreement
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * The sealed channel of Universal Control without the cable: this app dials the desktop, both
 * prove the key of the pair, and every pointer move and key comes sealed (AES-256-GCM, counted in
 * order) with keys of this connection only. The protocol is in `lume-universal` (`channel.rs`),
 * checked against the same vectors.
 */
object UniversalChannel {
    val MAGIC = byteArrayOf('L'.code.toByte(), 'M'.code.toByte(), 'U'.code.toByte(), 'C'.code.toByte(), 2)
    const val POINT_LEN = 65
    private const val TAG_LEN = 16
    const val MAX_MESSAGE = 4096
    private const val MAX_RECORDS = 1L shl 32

    /** The pairing was not proved: dialling again would not help. */
    class Refused(why: String) : IOException(why)

    /** The last two are for the datagrams ([UniversalMotion]). */
    class Keys(
        val device: ByteArray, val desktop: ByteArray, val motionDevice: ByteArray, val motionDesktop: ByteArray,
    )

    fun transcript(challenge: ByteArray, hello: ByteArray): ByteArray =
        MessageDigest.getInstance("SHA-256").run {
            update("LMUC2".toByteArray(Charsets.US_ASCII))
            update(challenge)
            digest(hello)
        }

    fun proof(role: String, key: ByteArray, t: ByteArray): ByteArray =
        SidecarAuth.hmacSha256(key, "LMUC2 $role ".toByteArray(Charsets.US_ASCII) + t)

    fun derive(key: ByteArray, t: ByteArray, shared: ByteArray): Keys {
        val ikm = shared + key
        fun make(role: String) = SidecarCipher.hkdfSha256(t, ikm, "LMUC2 $role".toByteArray(Charsets.US_ASCII), 32)
        return Keys(
            device = make("device"), desktop = make("desktop"),
            motionDevice = make("motion device"), motionDesktop = make("motion desktop"),
        )
    }

    private fun writePart(out: OutputStream, bytes: ByteArray) {
        out.write(byteArrayOf((bytes.size ushr 8).toByte(), bytes.size.toByte()) + bytes)
        out.flush()
    }

    private fun readPart(input: DataInputStream, size: Int): ByteArray {
        if (input.readUnsignedShort() != size) throw IOException("handshake not understood")
        return ByteArray(size).also(input::readFully)
    }

    private fun fixed(v: BigInteger): ByteArray {
        val raw = v.toByteArray()
        val out = ByteArray(32)
        val n = minOf(raw.size, 32)
        System.arraycopy(raw, raw.size - n, out, 32 - n, n)
        return out
    }

    /** The device's side of the handshake, up to the keys. The socket's timeout bounds it. */
    fun dial(input: DataInputStream, output: OutputStream, key: ByteArray, deviceId: String, name: String): Keys {
        require(key.size == 32)
        output.write(MAGIC)
        output.flush()
        if (!ByteArray(5).also(input::readFully).contentEquals(MAGIC)) throw IOException("another protocol")
        val challenge = readPart(input, 32 + POINT_LEN)
        val pair = KeyPairGenerator.getInstance("EC").run {
            initialize(ECGenParameterSpec("secp256r1"))
            generateKeyPair()
        }
        val mine = pair.public as ECPublicKey
        val who = JSONObject().put("device_id", deviceId).put("name", name).toString().toByteArray(Charsets.UTF_8)
        val hello = ByteArray(32).also { SecureRandom().nextBytes(it) } +
            byteArrayOf(4) + fixed(mine.w.affineX) + fixed(mine.w.affineY) + who
        val t = transcript(challenge, hello)
        writePart(output, hello + proof("device", key, t))
        val answer = try {
            readPart(input, 32)
        } catch (e: java.io.EOFException) {
            throw Refused("the desktop refused the pairing")
        }
        if (!MessageDigest.isEqual(answer, proof("desktop", key, t))) {
            throw Refused("the desktop did not prove the pairing")
        }
        if (challenge[32] != 4.toByte()) throw IOException("point not understood")
        val theirs = KeyFactory.getInstance("EC").generatePublic(
            ECPublicKeySpec(
                ECPoint(BigInteger(1, challenge.copyOfRange(33, 65)), BigInteger(1, challenge.copyOfRange(65, 97))),
                mine.params,
            )
        )
        val shared = KeyAgreement.getInstance("ECDH").run {
            init(pair.private)
            doPhase(theirs, true)
            generateSecret()
        }
        return derive(key, t, shared)
    }

    private fun nonce(counter: Long): ByteArray = ByteBuffer.allocate(12).putInt(0).putLong(counter).array()

    class Sealer(key: ByteArray) {
        private val key = SecretKeySpec(key, "AES")
        private val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        private var counter = 0L

        fun seal(message: ByteArray): ByteArray {
            if (message.size > MAX_MESSAGE || counter >= MAX_RECORDS) throw IOException("message too long, or key worn out")
            val len = message.size + TAG_LEN
            val head = byteArrayOf((len ushr 8).toByte(), len.toByte())
            cipher.init(Cipher.ENCRYPT_MODE, key, GCMParameterSpec(TAG_LEN * 8, nonce(counter)))
            cipher.updateAAD(head)
            counter++
            return head + cipher.doFinal(message)
        }
    }

    class Reader(key: ByteArray, private val input: DataInputStream) {
        private val key = SecretKeySpec(key, "AES")
        private val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        private var counter = 0L

        fun next(): ByteArray {
            val head = ByteArray(2).also(input::readFully)
            val len = ((head[0].toInt() and 0xff) shl 8) or (head[1].toInt() and 0xff)
            if (len < 1 + TAG_LEN || len > MAX_MESSAGE + TAG_LEN || counter >= MAX_RECORDS) {
                throw IOException("record length out of range, or key worn out")
            }
            val record = ByteArray(len).also(input::readFully)
            return try {
                cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_LEN * 8, nonce(counter)))
                cipher.updateAAD(head)
                cipher.doFinal(record).also { counter++ }
            } catch (e: java.security.GeneralSecurityException) {
                throw IOException("a record does not open: changed, replayed or out of order", e)
            }
        }
    }
}

enum class Which { MOUSE, KEYBOARD }

/** How this device can take the pointer now, in the protocol's order. */
enum class Inject { NONE, TOUCH, HID, /** The person paused it here: not by the cable either. */ PAUSED }

/** What the desktop says (`ToDevice` in `channel.rs`). */
sealed interface FromDesktop {
    data object Enter : FromDesktop
    data object Leave : FromDesktop
    /** The person took back there the pause made here. */
    data object Resume : FromDesktop
    /** [x], [y] in px of the screen as it is turned now; [wheel] up and [pan] right positive. */
    data class Pointer(val x: Float, val y: Float, val buttons: Int, val wheel: Int, val pan: Int) : FromDesktop
    data class Text(val text: String) : FromDesktop {
        // What is typed may be a password: never in a log.
        override fun toString() = "Text(${text.length})"
    }
    data class Key(val code: Int, val mods: Int, val pressed: Boolean) : FromDesktop {
        override fun toString() = "Key"
    }
    class HidOpen(val which: Which, val lines: ByteArray) : FromDesktop
    class HidLine(val which: Which, val line: ByteArray) : FromDesktop
    data class HidClose(val which: Which) : FromDesktop
    data class Ping(val n: Int) : FromDesktop
    /** On the cable, which is what the desktop uses: next to no signs of life meanwhile. */
    data class Rest(val on: Boolean) : FromDesktop

    companion object {
        const val SHIFT = 1
        const val CTRL = 2
        const val ALT = 4
        const val META = 8

        fun decode(m: ByteArray): FromDesktop? {
            if (m.isEmpty()) return null
            val p = ByteBuffer.wrap(m, 1, m.size - 1).order(ByteOrder.LITTLE_ENDIAN)
            val size = p.remaining()
            fun which() = Which.entries.getOrNull(p.get().toInt())
            fun rest() = ByteArray(p.remaining()).also { p.get(it) }
            return when (m[0].toInt()) {
                0x01 -> Enter.takeIf { size == 0 }
                0x02 -> Leave.takeIf { size == 0 }
                0x03 -> if (size != 11) null else Pointer(p.float, p.float, p.get().toInt() and 0xff, p.get().toInt(), p.get().toInt())
                0x04 -> Text(String(rest(), Charsets.UTF_8))
                0x05 -> if (size != 4) null else Key(p.short.toInt() and 0xffff, p.get().toInt() and 0xff, p.get().toInt() != 0)
                0x06 -> if (size < 1) null else which()?.let { HidOpen(it, rest()) }
                0x07 -> if (size < 1) null else which()?.let { HidLine(it, rest()) }
                0x08 -> if (size != 1) null else which()?.let(::HidClose)
                0x09 -> if (size != 4) null else Ping(p.int)
                0x0a -> if (size != 1) null else Rest(p.get().toInt() != 0)
                0x0d -> Resume.takeIf { size == 0 }
                else -> null
            }
        }
    }
}

/** What this device says (`FromDevice` in `channel.rs`). */
object ToDesktop {
    fun status(width: Int, height: Int, speed: Int?, inject: Inject): ByteArray =
        ByteBuffer.allocate(7).order(ByteOrder.LITTLE_ENDIAN).put(0x81.toByte())
            .putShort(width.toShort()).putShort(height.toShort())
            .put((speed ?: -128).toByte()).put(inject.ordinal.toByte()).array()

    fun pong(n: Int): ByteArray =
        ByteBuffer.allocate(5).order(ByteOrder.LITTLE_ENDIAN).put(0x82.toByte()).putInt(n).array()

    fun hidGone(which: Which): ByteArray = byteArrayOf(0x83.toByte(), which.ordinal.toByte())

    /** Datagrams are taken on this port, by this Android (`SDK_INT`, and [Ballistics.FLAT]). */
    fun motion(port: Int, android: Int): ByteArray =
        ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).put(0x84.toByte()).putShort(port.toShort()).put(android.toByte()).array()
}
