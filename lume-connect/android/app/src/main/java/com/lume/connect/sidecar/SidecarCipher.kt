package com.lume.connect.sidecar

import java.io.DataInputStream
import java.io.IOException
import java.io.OutputStream
import java.security.MessageDigest
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * Protocol 3 of the Sidecar: everything after the handshake is sealed (F49), over USB, Tailscale
 * and LAN alike. The handshake of protocol 2 ([SidecarAuth]) stays; its two nonces, the token and
 * the exact bytes of the `ClientHello` give the keys of the connection.
 *
 * Keys (HKDF-SHA256, RFC 5869, one per direction and per channel):
 * - `prk = HMAC(salt = "<server nonce><client nonce>", token)`;
 * - `key = HMAC(prk, "LMSC3 <server|client> <channel> <sha256 hex of the ClientHello>" || 0x01)`.
 *
 * Records, after the server's `AuthProof`: `len: u32 BE` + AES-256-GCM of the frame as it was in
 * the clear (type, len, flags, payload) with its 16-byte tag. Nonce = 4 zero bytes + the record's
 * counter (`u64 BE`), from 0 in each direction, never sent; the `len` is the additional data. A
 * record changed, replayed, dropped or moved does not open, and the connection ends.
 *
 * The same strings are in `lume-sidecar` (`crypt.rs`), with the same vectors.
 */
object SidecarCipher {
    const val TAG_LEN = 16
    const val HEADER_LEN = 9
    const val MAX_RECORD = HEADER_LEN + SidecarProtocol.MAX_FRAME_BYTES + TAG_LEN
    /** Bytes one key may seal before the connection is made again (as `crypt::MAX_SEALED_BYTES`). */
    const val MAX_SEALED_BYTES = 1L shl 38
    /** Records one key seals or opens at most: the 2^32 a GCM key may take (as `crypt::MAX_RECORDS`). */
    const val MAX_RECORDS = 1L shl 32

    class Keys(val server: ByteArray, val client: ByteArray)

    fun hkdfSha256(salt: ByteArray, ikm: ByteArray, info: ByteArray, len: Int): ByteArray {
        require(len <= 255 * 32)
        val prk = SidecarAuth.hmacSha256(salt, ikm)
        val okm = java.io.ByteArrayOutputStream(len)
        var t = ByteArray(0)
        var i = 1
        while (okm.size() < len) {
            t = SidecarAuth.hmacSha256(prk, t + info + byteArrayOf(i.toByte()))
            okm.write(t)
            i++
        }
        return okm.toByteArray().copyOf(len)
    }

    fun derive(token: String, serverNonce: String, clientNonce: String, channel: String, clientHello: ByteArray): Keys {
        val salt = (serverNonce + clientNonce).toByteArray(Charsets.UTF_8)
        val hello = SidecarAuth.hex(MessageDigest.getInstance("SHA-256").digest(clientHello))
        fun key(role: String) = hkdfSha256(
            salt,
            token.toByteArray(Charsets.UTF_8),
            "LMSC3 $role $channel $hello".toByteArray(Charsets.UTF_8),
            32
        )
        return Keys(server = key("server"), client = key("client"))
    }

    private fun nonce(counter: Long): ByteArray {
        val n = ByteArray(12)
        for (i in 0 until 8) n[4 + i] = (counter ushr (56 - 8 * i)).toByte()
        return n
    }

    private fun be32(v: Int) = byteArrayOf((v ushr 24).toByte(), (v ushr 16).toByte(), (v ushr 8).toByte(), v.toByte())

    /** What a frame of [payload] bytes takes on the wire. */
    fun recordSize(payload: Int): Int = 4 + HEADER_LEN + payload + TAG_LEN

    private fun wornOut() = IOException("Chave do Sidecar gasta: a conexão é refeita")

    /** Seals frames in one direction. */
    class Sealer(key: ByteArray) {
        private val key = SecretKeySpec(key, "AES")
        private val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        internal var counter = 0L
        internal var sealed = 0L

        /** One record (with its `len`) holding the frame `type`/`flags`/`payload`. */
        @Synchronized
        fun seal(type: Byte, flags: Int, payload: ByteArray, off: Int = 0, len: Int = payload.size): ByteArray {
            if (len > SidecarProtocol.MAX_FRAME_BYTES) throw IOException("frame exceeds MAX_FRAME_BYTES")
            val plainLen = HEADER_LEN + len
            if (sealed + plainLen > MAX_SEALED_BYTES || counter >= MAX_RECORDS) throw wornOut()
            val plain = ByteArray(plainLen)
            plain[0] = type
            System.arraycopy(be32(len), 0, plain, 1, 4)
            System.arraycopy(be32(flags), 0, plain, 5, 4)
            System.arraycopy(payload, off, plain, HEADER_LEN, len)
            val recLen = be32(plainLen + TAG_LEN)
            cipher.init(Cipher.ENCRYPT_MODE, key, GCMParameterSpec(TAG_LEN * 8, nonce(counter)))
            cipher.updateAAD(recLen)
            val out = ByteArray(4 + plainLen + TAG_LEN)
            System.arraycopy(recLen, 0, out, 0, 4)
            val n = cipher.doFinal(plain, 0, plainLen, out, 4)
            check(n == plainLen + TAG_LEN)
            counter++
            sealed += plainLen
            return out
        }

        fun write(out: OutputStream, type: Byte, flags: Int, payload: ByteArray) {
            out.write(seal(type, flags, payload))
        }
    }

    /**
     * Opens the records of one direction, in order, into a buffer it reuses (the 60–120 fps video
     * loop does not make a new array per frame). After [readNext], the frame is [type], [flags] and
     * [length] bytes of [buffer] from [offset].
     */
    class Reader(key: ByteArray, private val initialCapacity: Int = 256 * 1024) {
        private val key = SecretKeySpec(key, "AES")
        private val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        internal var counter = 0L
        internal var opened = 0L
        private val lenBuf = ByteArray(4)
        private var record = ByteArray(initialCapacity)
        var buffer: ByteArray = ByteArray(initialCapacity)
            private set
        val offset: Int get() = HEADER_LEN
        var type: Byte = 0
            private set
        var flags: Int = 0
            private set
        var length: Int = 0
            private set
        /** Nanoseconds the last [readNext] spent opening (for the stats). */
        var openNanos: Long = 0
            private set

        fun readNext(input: DataInputStream) {
            input.readFully(lenBuf)
            val recLen = ((lenBuf[0].toInt() and 0xff) shl 24) or ((lenBuf[1].toInt() and 0xff) shl 16) or
                ((lenBuf[2].toInt() and 0xff) shl 8) or (lenBuf[3].toInt() and 0xff)
            if (recLen < HEADER_LEN + TAG_LEN || recLen > MAX_RECORD) {
                throw IOException("Registro do Sidecar com tamanho inválido: $recLen")
            }
            if (record.size > 4 * 1024 * 1024 && recLen < 1024 * 1024) {
                // A keyframe made them big: don't keep megabytes for the P-frames.
                record = ByteArray(initialCapacity)
                buffer = ByteArray(initialCapacity)
            }
            if (recLen > record.size) record = ByteArray(maxOf(recLen, record.size * 2))
            input.readFully(record, 0, recLen)
            if (recLen > buffer.size) buffer = ByteArray(maxOf(recLen, buffer.size * 2))
            // The host stops at the same limits: a record past them is not its own.
            if (counter >= MAX_RECORDS || opened + (recLen - TAG_LEN) > MAX_SEALED_BYTES) throw wornOut()
            val t0 = System.nanoTime()
            val plainLen = try {
                cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_LEN * 8, nonce(counter)))
                cipher.updateAAD(lenBuf)
                cipher.doFinal(record, 0, recLen, buffer, 0)
            } catch (e: AEADBadTagException) {
                throw IOException("Registro do Sidecar não confere (alterado, repetido ou fora de ordem): conexão encerrada", e)
            }
            openNanos = System.nanoTime() - t0
            counter++
            opened += plainLen
            if (plainLen < HEADER_LEN) throw IOException("Quadro cifrado curto demais")
            type = buffer[0]
            val len = ((buffer[1].toInt() and 0xff) shl 24) or ((buffer[2].toInt() and 0xff) shl 16) or
                ((buffer[3].toInt() and 0xff) shl 8) or (buffer[4].toInt() and 0xff)
            flags = ((buffer[5].toInt() and 0xff) shl 24) or ((buffer[6].toInt() and 0xff) shl 16) or
                ((buffer[7].toInt() and 0xff) shl 8) or (buffer[8].toInt() and 0xff)
            if (len != plainLen - HEADER_LEN) throw IOException("Quadro cifrado com tamanho que não confere")
            length = len
        }

        /** The frame just read, as a copy. */
        fun frame(): SidecarProtocol.RawFrame =
            SidecarProtocol.RawFrame(type, flags, buffer.copyOfRange(offset, offset + length))

        fun readFrame(input: DataInputStream): SidecarProtocol.RawFrame {
            readNext(input)
            return frame()
        }
    }
}
