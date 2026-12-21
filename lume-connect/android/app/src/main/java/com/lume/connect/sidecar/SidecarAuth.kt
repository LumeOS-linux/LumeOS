package com.lume.connect.sidecar

import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Locale
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Protocol 2 of the Sidecar: mutual challenge-response on the shared token, before anything else
 * (R-F25e 2nd round). The token never goes on the wire, in any transport (USB, Tailscale, LAN).
 *
 * 1. Both sides send the preamble `LMSC` + 2; the server then sends `AuthChallenge`
 *    `{"nonce": <64 hex>}`.
 * 2. The client sends `ClientHello` with `"auth": {"nonce": <64 hex>, "mac": clientMac(...)}`.
 * 3. The server answers `AuthProof` `{"mac": serverMac(...)}` (or a refusing `ServerHello`), and
 *    only then the `ServerHello` of the session. The client goes on only with a valid proof.
 *
 * MACs are HMAC-SHA256 with the token as the key over
 * `"LMSC2 <client|server> <server nonce> <client nonce> <channel>"`, in lowercase hex. The same
 * strings are in `lume-sidecar` (`auth.rs`), with the same test vector.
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

    private fun mac(role: String, token: String, serverNonce: String, clientNonce: String, channel: String): String =
        hex(
            hmacSha256(
                token.toByteArray(Charsets.UTF_8),
                "LMSC2 $role $serverNonce $clientNonce $channel".toByteArray(Charsets.UTF_8)
            )
        )

    fun clientMac(token: String, serverNonce: String, clientNonce: String, channel: String): String =
        mac("client", token, serverNonce, clientNonce, channel)

    fun serverMac(token: String, serverNonce: String, clientNonce: String, channel: String): String =
        mac("server", token, serverNonce, clientNonce, channel)

    /** The server proved it knows `token` (constant time). */
    fun serverProved(token: String, serverNonce: String, clientNonce: String, channel: String, proof: String): Boolean =
        MessageDigest.isEqual(
            serverMac(token, serverNonce, clientNonce, channel).toByteArray(Charsets.US_ASCII),
            proof.lowercase(Locale.ROOT).toByteArray(Charsets.US_ASCII)
        )
}
