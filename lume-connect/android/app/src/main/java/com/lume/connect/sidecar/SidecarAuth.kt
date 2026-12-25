package com.lume.connect.sidecar

import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Locale
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * The handshake of the Sidecar: mutual challenge-response on the shared token, before anything
 * else. The token never goes on the wire, in any transport (USB, Tailscale, LAN).
 *
 * 1. Both sides send the preamble `LMSC` + 3; the server then sends `AuthChallenge`
 *    `{"nonce": <64 hex>}`.
 * 2. The client sends `ClientHello` with `"auth": {"nonce": <64 hex>, "mac": clientMac(...)}`.
 * 3. The server answers `AuthProof` `{"mac": serverMac(...)}` (or a refusing `ServerHello`), and
 *    only then the `ServerHello` of the session. The client goes on only with a valid proof.
 *
 * MACs are HMAC-SHA256 with the token as the key over
 * `"LMSC3 <client|server> <server nonce> <client nonce> <channel> <hello digest>"`, in lowercase
 * hex. The hello digest is the SHA-256 of the exact `ClientHello` bytes with [MAC_PLACEHOLDER] where
 * the MAC goes ([withMac] fills it in last, in place): a hello changed on the way is refused before
 * the server acts on it. The same strings are in `lume-sidecar` (`auth.rs`), with the same vector.
 */
object SidecarAuth {
    private val random = SecureRandom()

    fun hmacSha256(key: ByteArray, msg: ByteArray): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(key, "HmacSHA256"))
        return mac.doFinal(msg)
    }

    fun hex(bytes: ByteArray): String = bytes.joinToString("") { "%02x".format(it) }

    fun newNonce(): String = ByteArray(32).also { random.nextBytes(it) }.let(::hex)

    fun isNonce(s: String): Boolean = s.length == 64 && s.all { it in '0'..'9' || it in 'a'..'f' }

    /** What stands for the MAC in the `ClientHello` the MAC covers: 64 zeros. */
    val MAC_PLACEHOLDER = "0".repeat(64)

    fun helloDigest(hello: ByteArray): String =
        hex(MessageDigest.getInstance("SHA-256").digest(hello))

    /** [hello] (with [MAC_PLACEHOLDER] written once, as the MAC) with [mac] in its place. */
    fun withMac(hello: ByteArray, mac: String): ByteArray {
        val text = String(hello, Charsets.UTF_8)
        val quoted = "\"$MAC_PLACEHOLDER\""
        val at = text.indexOf(quoted)
        require(at >= 0 && text.indexOf(quoted, at + 1) < 0 && mac.length == MAC_PLACEHOLDER.length) {
            "the hello must hold the MAC placeholder once"
        }
        return (text.substring(0, at + 1) + mac + text.substring(at + 1 + mac.length)).toByteArray(Charsets.UTF_8)
    }

    private fun mac(
        role: String,
        token: String,
        serverNonce: String,
        clientNonce: String,
        channel: String,
        helloDigest: String
    ): String =
        hex(
            hmacSha256(
                token.toByteArray(Charsets.UTF_8),
                "LMSC3 $role $serverNonce $clientNonce $channel $helloDigest".toByteArray(Charsets.UTF_8)
            )
        )

    fun clientMac(token: String, serverNonce: String, clientNonce: String, channel: String, helloDigest: String): String =
        mac("client", token, serverNonce, clientNonce, channel, helloDigest)

    fun serverMac(token: String, serverNonce: String, clientNonce: String, channel: String, helloDigest: String): String =
        mac("server", token, serverNonce, clientNonce, channel, helloDigest)

    /**
     * What stands for the token over the relay, which knows the token: made of the key only this
     * device and its desktop have ([com.lume.connect.pair.PairFormat.Use.SIDECAR]) and of the
     * ephemeral exchange of this connection. `relay_secret` in `auth.rs`, with the same vector.
     */
    fun relaySecret(pair: ByteArray, shared: ByteArray, serverPoint: ByteArray, clientPoint: ByteArray): String =
        hex(SidecarCipher.hkdfSha256(serverPoint + clientPoint, shared + pair, "LMSC3 relay".toByteArray(Charsets.US_ASCII), 32))

    fun unhex(s: String): ByteArray? =
        if (s.length % 2 != 0 || s.any { Character.digit(it, 16) < 0 }) null
        else ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }

    /** The server proved it knows `token` (constant time). */
    fun serverProved(
        token: String,
        serverNonce: String,
        clientNonce: String,
        channel: String,
        helloDigest: String,
        proof: String
    ): Boolean =
        MessageDigest.isEqual(
            serverMac(token, serverNonce, clientNonce, channel, helloDigest).toByteArray(Charsets.US_ASCII),
            proof.lowercase(Locale.ROOT).toByteArray(Charsets.US_ASCII)
        )
}
