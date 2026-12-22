package com.lume.connect.pair

import java.math.BigInteger
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.interfaces.ECPublicKey
import java.security.spec.ECFieldFp
import java.security.spec.ECGenParameterSpec
import java.security.spec.ECParameterSpec
import java.security.spec.ECPoint
import java.security.spec.ECPublicKeySpec
import javax.crypto.KeyAgreement

/** Points of P-256 as they travel: 4, x and y, 65 bytes (`Ephemeral` in `lume-secure`). */
object P256 {
    const val POINT_LEN = 65

    /** One side of one exchange, gone with it. */
    class Ephemeral internal constructor(private val private: PrivateKey, val public: ByteArray) {
        /** The shared secret (the x coordinate); null for a [peer] that is no point of the curve. */
        fun agree(peer: ByteArray): ByteArray? {
            val w = point(peer) ?: return null
            return KeyAgreement.getInstance("ECDH").run {
                init(private)
                doPhase(KeyFactory.getInstance("EC").generatePublic(ECPublicKeySpec(w, params)), true)
                generateSecret()
            }
        }
    }

    fun ephemeral(): Ephemeral = generator().generateKeyPair().let {
        Ephemeral(it.private, bytes((it.public as ECPublicKey).w))
    }

    private fun generator() =
        KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }

    internal val params: ECParameterSpec by lazy { (generator().generateKeyPair().public as ECPublicKey).params }

    /** Checked here: not every provider refuses a point off the curve, and one gives the key away. */
    internal fun point(b: ByteArray): ECPoint? {
        if (b.size != POINT_LEN || b[0] != 4.toByte()) return null
        val x = BigInteger(1, b.copyOfRange(1, 33))
        val y = BigInteger(1, b.copyOfRange(33, 65))
        val p = (params.curve.field as ECFieldFp).p
        if (x >= p || y >= p) return null
        val right = (x.pow(3) + params.curve.a * x + params.curve.b).mod(p)
        return if (y.pow(2).mod(p) == right) ECPoint(x, y) else null
    }

    private fun bytes(w: ECPoint): ByteArray = byteArrayOf(4) + fixed(w.affineX) + fixed(w.affineY)

    private fun fixed(v: BigInteger): ByteArray {
        val raw = v.toByteArray()
        val n = minOf(raw.size, 32)
        return ByteArray(32).also { raw.copyInto(it, 32 - n, raw.size - n) }
    }
}
