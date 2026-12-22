package com.lume.connect.pair

import com.lume.connect.sidecar.SidecarAuth.hmacSha256
import com.lume.connect.sidecar.SidecarCipher.hkdfSha256
import java.nio.ByteBuffer
import java.security.GeneralSecurityException
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * The formats around the pair's own key, the one the relay never learns: how the two sides agree
 * on it over the cable (`LMKP1`), what comes out of it for each use (`LMPK1`), and a request
 * sealed with it (`LMEX1`). Bytes only: who may ask, when, and how often is their callers'.
 *
 * `pair.rs` of `lume-secure` is the same on the desktop. Both are tested against
 * `pair-vectors.json`, which a third implementation makes.
 */
object PairFormat {
    private val VERSION = byteArrayOf(1)
    const val ID_LEN = 16
    private const val TAG_LEN = 16

    /** Each value after its length (u32 BE), so no two lists of values give the same bytes. */
    internal fun fields(vararg parts: ByteArray): ByteArray =
        ByteBuffer.allocate(parts.sumOf { it.size + 4 }).apply { parts.forEach { putInt(it.size).put(it) } }.array()

    private fun sha256(label: String, body: ByteArray) =
        MessageDigest.getInstance("SHA-256").digest(label.toByteArray(Charsets.US_ASCII) + body)

    private fun mac(key: ByteArray, label: String, body: ByteArray) =
        hmacSha256(key, label.toByteArray(Charsets.US_ASCII) + body)

    private fun derive(salt: ByteArray, ikm: ByteArray, label: String, len: Int = 32) =
        hkdfSha256(salt, ikm, label.toByteArray(Charsets.US_ASCII), len)

    /** What a key made from the pair's is for. One never stands in for another. */
    enum class Use(internal val label: String) {
        EXEC("LMPK1 exec"), PROVE("LMPK1 prove"), UNIVERSAL("LMPK1 universal"), SIDECAR("LMPK1 sidecar")
    }

    /** The key of one computer and one device; [bytes] are for the record that keeps it only. */
    class PairKey(internal val bytes: ByteArray) {
        init {
            require(bytes.size == 32)
        }

        fun forUse(use: Use): ByteArray = derive(ByteArray(32), bytes, use.label)
    }

    /** The two ends, by the ids they are paired with. */
    class Ends(pc: String, device: String) {
        internal val pc = pc.toByteArray(Charsets.UTF_8)
        internal val device = device.toByteArray(Charsets.UTF_8)
    }

    /** What one side shows of itself in an exchange: its ephemeral point and 32 random bytes. */
    class Shown(internal val point: ByteArray, internal val nonce: ByteArray) {
        init {
            require(point.size == P256.POINT_LEN && nonce.size == 32)
        }
    }

    /**
     * What the computer sends first: it can no longer choose its [Shown] by the device's, which is
     * what makes six digits enough.
     */
    fun commitment(ends: Ends, pc: Shown): ByteArray =
        sha256("LMKP1 commit", fields(VERSION, ends.pc, ends.device, pc.point, pc.nonce))

    class Agreed(val key: PairKey, val code: String)

    /**
     * The pair's key and the six digits the person compares. Null when [pc] is not what the
     * computer had committed to.
     */
    fun agreed(ends: Ends, commitment: ByteArray, device: Shown, pc: Shown, shared: ByteArray): Agreed? {
        require(shared.size == 32)
        if (!MessageDigest.isEqual(commitment, commitment(ends, pc))) return null
        val t = sha256(
            "LMKP1",
            fields(VERSION, ends.pc, ends.device, commitment, device.point, device.nonce, pc.point, pc.nonce)
        )
        val code = ByteBuffer.wrap(derive(t, shared, "LMKP1 code", 8)).long
        return Agreed(
            PairKey(derive(t, shared, "LMKP1 key")),
            java.lang.Long.remainderUnsigned(code, 1_000_000).toString().padStart(6, '0')
        )
    }

    enum class Side(internal val label: String) { PC("LMPK1 prove pc"), DEVICE("LMPK1 prove dev") }

    /** That [side] has the key, for the device's challenge and the computer's. [prove]: [Use.PROVE]. */
    fun proof(prove: ByteArray, side: Side, ends: Ends, deviceChallenge: ByteArray, pcChallenge: ByteArray): ByteArray {
        require(prove.size == 32 && deviceChallenge.size == 32 && pcChallenge.size == 32)
        return mac(prove, side.label, fields(ends.pc, ends.device, deviceChallenge, pcChallenge))
    }

    /** Whether [got] is [side]'s [proof]. What comes from the other side is compared here, never with `==`. */
    fun verifyProof(
        prove: ByteArray, side: Side, ends: Ends, deviceChallenge: ByteArray, pcChallenge: ByteArray, got: ByteArray,
    ): Boolean = MessageDigest.isEqual(proof(prove, side, ends, deviceChallenge, pcChallenge), got)

    /** The handshake of one sealed request. [exec]: [Use.EXEC]. */
    class Handshake(private val exec: ByteArray, private val ends: Ends, private val id: ByteArray, pc: Shown) {
        init {
            require(exec.size == 32 && id.size == ID_LEN)
        }

        private val a = fields(VERSION, ends.pc, ends.device, id, pc.nonce, pc.point)

        /** The computer's, in `open`. */
        fun openProof(): ByteArray = mac(exec, "LMEX1 open", a)

        fun verifyOpenProof(got: ByteArray): Boolean = MessageDigest.isEqual(openProof(), got)

        private fun b(device: Shown) = a + fields(device.nonce, device.point)

        /** The device's, in `ready`. */
        fun readyProof(device: Shown): ByteArray = mac(exec, "LMEX1 ready", b(device))

        fun verifyReadyProof(device: Shown, got: ByteArray): Boolean = MessageDigest.isEqual(readyProof(device), got)

        /** The boxes of the request and of its response. */
        fun boxes(device: Shown, shared: ByteArray): Pair<SealBox, SealBox> {
            require(shared.size == 32)
            val t = sha256("LMEX1", b(device))
            fun make(way: String, from: ByteArray, to: ByteArray) = SealBox(
                derive(t, shared + exec, "LMEX1 $way"),
                fields(VERSION, way.toByteArray(Charsets.US_ASCII), from, to, id)
            )
            return make("req", ends.pc, ends.device) to make("res", ends.device, ends.pc)
        }
    }

    /**
     * One message, one way. Its key seals only that one, so the nonce is always zero and a second
     * [seal] throws. [open] may be tried again: rubbish under the same id must leave the true
     * message its chance.
     */
    class SealBox internal constructor(internal val key: ByteArray, private val aad: ByteArray) {
        private val sealed = java.util.concurrent.atomic.AtomicBoolean()

        private fun run(mode: Int, input: ByteArray): ByteArray = Cipher.getInstance("AES/GCM/NoPadding").run {
            init(mode, SecretKeySpec(key, "AES"), GCMParameterSpec(TAG_LEN * 8, ByteArray(12)))
            updateAAD(aad)
            doFinal(input)
        }

        fun seal(plain: ByteArray): ByteArray {
            check(sealed.compareAndSet(false, true)) { "a box seals one message" }
            return run(Cipher.ENCRYPT_MODE, plain)
        }

        fun open(sealed: ByteArray): ByteArray? {
            // Shorter than its tag, some providers throw what is no GeneralSecurityException.
            if (sealed.size < TAG_LEN) return null
            return try {
                run(Cipher.DECRYPT_MODE, sealed)
            } catch (_: GeneralSecurityException) {
                null
            }
        }
    }
}
