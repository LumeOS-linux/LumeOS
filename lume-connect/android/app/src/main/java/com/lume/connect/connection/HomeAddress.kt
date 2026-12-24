package com.lume.connect.connection

import java.net.Inet4Address
import java.net.InetAddress

/**
 * The addresses the desktop may be at: the home network's (RFC 1918) and, where [tailnet] says
 * so, Tailscale's. What tells an address may come through the relay, so nobody out on the
 * internet can be meant: no public address, no link-local, no name.
 *
 * It says where a connection may go, not who is there: a Tailscale address may be anybody's on
 * the tailnet. That takes the person's word, or a key the relay does not have.
 */
object HomeAddress {
    /**
     * An address written out, as the four bytes to connect to: the text is never read again, by a
     * resolver or by another parser. Null for all else: names, IPv6, short or octal-looking forms.
     */
    fun of(text: String, tailnet: Boolean): InetAddress? {
        val parts = text.split('.')
        if (parts.size != 4) return null
        val bytes = parts.map { p ->
            if (p.length !in 1..3 || p.any { it !in '0'..'9' } || (p.length > 1 && p[0] == '0')) return null
            p.toInt().also { if (it > 255) return null }
        }
        return InetAddress.getByAddress(ByteArray(4) { bytes[it].toByte() }).takeIf { allowed(it, tailnet) }
    }

    /**
     * Where to connect to [host], which only the person may have given as a name; null: nowhere.
     * The answer is what to dial: asked again, a name may say something else.
     */
    fun resolve(host: String, tailnet: Boolean): InetAddress? = of(host, tailnet)
        ?: runCatching { InetAddress.getAllByName(host) }.getOrNull()?.firstOrNull { allowed(it, tailnet) }

    /** However the address was come by. Not the first and the last of a range: nobody has those. */
    fun allowed(address: InetAddress, tailnet: Boolean): Boolean {
        if (address !is Inet4Address) return false
        val n = address.address.fold(0L) { acc, b -> (acc shl 8) or (b.toLong() and 0xff) }
        return n in TEN || n in B172 || n in C192 || (tailnet && n in TAILNET)
    }

    /** One of Tailscale's: there only while it is on. */
    fun isTailnet(address: InetAddress): Boolean = allowed(address, tailnet = true) && !allowed(address, tailnet = false)

    private fun inside(a: Int, b: Int, bits: Int): LongRange {
        val first = (a.toLong() shl 24) or (b.toLong() shl 16)
        return first + 1..first + (1L shl (32 - bits)) - 2
    }

    private val TEN = inside(10, 0, 8)
    private val B172 = inside(172, 16, 12)
    private val C192 = inside(192, 168, 16)
    private val TAILNET = inside(100, 64, 10)
}
