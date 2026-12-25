package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SidecarAuthTest {
    private val sn = "11".repeat(32)
    private val cn = "22".repeat(32)

    @Test
    fun hmacIsTheOneOfRfc4231() {
        val mac = SidecarAuth.hmacSha256(
            "Jefe".toByteArray(),
            "what do ya want for nothing?".toByteArray()
        )
        assertEquals("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843", SidecarAuth.hex(mac))
    }

    private val hello = """{"device_id":"t","auth":{"nonce":"$cn","mac":"${SidecarAuth.MAC_PLACEHOLDER}"}}""".toByteArray()
    private val digest = SidecarAuth.helloDigest(hello)

    /** The same vector is in lume-sidecar's auth.rs: both sides compute the same strings. */
    @Test
    fun theMacsAreTheSameAsTheServers() {
        assertEquals("f7f0e763b716f83cddd0495f215650f0ead28fae314ef3ded52764f5ea6a05b5", digest)
        assertEquals(
            "6a3f419b3ada8e7996b2b54a83095f271a0a13816630b7247e7beef1bb5d2207",
            SidecarAuth.clientMac("lume-test-token", sn, cn, "video", digest)
        )
        assertEquals(
            "df2ee48c5ea1c0ce914c0ef779e2d012f2a84387779b69d110295416cba6aa74",
            SidecarAuth.serverMac("lume-test-token", sn, cn, "video", digest)
        )
        assertEquals(
            "ca5083a3d20be02016e2ae4bcdcbc800c7a1f875f60199b8aca8b8d037e7eb29",
            SidecarAuth.clientMac("lume-test-token", sn, cn, "input", digest)
        )
    }

    /** The MAC goes in last, in the placeholder's place, the same length: nothing else moves. */
    @Test
    fun theMacIsWrittenWhereThePlaceholderWas() {
        val mac = "ab".repeat(32)
        val sent = String(SidecarAuth.withMac(hello, mac))
        assertEquals(String(hello).replace(SidecarAuth.MAC_PLACEHOLDER, mac), sent)
        assertEquals(hello.size, sent.length)
        val twice = """{"x":"${SidecarAuth.MAC_PLACEHOLDER}","mac":"${SidecarAuth.MAC_PLACEHOLDER}"}""".toByteArray()
        assertTrue(runCatching { SidecarAuth.withMac(twice, mac) }.isFailure)
        assertTrue(runCatching { SidecarAuth.withMac("{}".toByteArray(), mac) }.isFailure)
    }

    @Test
    fun onlyAServerThatKnowsTheTokenProvesIt() {
        val good = SidecarAuth.serverMac("lume-test-token", sn, cn, "video", digest)
        assertTrue(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", digest, good))
        assertTrue(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", digest, good.uppercase()))
        assertFalse(SidecarAuth.serverProved("lume-test-token", sn, cn, "input", digest, good))
        assertFalse(SidecarAuth.serverProved("other", sn, cn, "video", digest, good))
        // A proof over another hello (changed on the way) is no proof of this one.
        assertFalse(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", "00".repeat(32), good))
        // Echoing the client's own MAC back is no proof.
        val echo = SidecarAuth.clientMac("lume-test-token", sn, cn, "video", digest)
        assertFalse(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", digest, echo))
        assertFalse(SidecarAuth.serverProved("lume-test-token", sn, cn, "video", digest, ""))
    }

    @Test
    fun noncesAreFreshAndWellFormed() {
        val a = SidecarAuth.newNonce()
        val b = SidecarAuth.newNonce()
        assertTrue(SidecarAuth.isNonce(a))
        assertNotEquals(a, b)
        assertFalse(SidecarAuth.isNonce("zz".repeat(32)))
        assertFalse(SidecarAuth.isNonce("11"))
    }

    /** The same vector is in lume-sidecar's auth.rs. */
    @Test
    fun theSecretOverTheRelayIsTheSameAsTheServers() {
        fun of(v: Int, n: Int) = ByteArray(n) { v.toByte() }
        assertEquals(
            "8566f9016ad0249ec60a775a9b189f7933ca0e35f8358556f1f89c0d5b2de953",
            SidecarAuth.relaySecret(of(1, 32), of(2, 32), of(3, 65), of(4, 65))
        )
    }
}
