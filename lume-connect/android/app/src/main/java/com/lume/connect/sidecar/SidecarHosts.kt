package com.lume.connect.sidecar

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/**
 * Where the desktop's Sidecar listens, as it announced on the Lume Connect bus (topic
 * [TOPIC], F49): its LAN and Tailscale addresses and the port. With it the tablet finds the PC
 * over Wi-Fi without anyone typing an address. The last one is kept across restarts of the app.
 *
 * Only address literals are taken (no names to resolve), at most [MAX_HOSTS]. They come from the
 * paired channel, and the handshake makes a wrong one harmless anyway: a host has to prove the
 * token before anything goes on.
 */
object SidecarHosts {
    const val TOPIC = "sidecar_hosts"
    const val MAX_HOSTS = 8
    private const val PREFS = "lume_sidecar_hosts"
    private const val KEY = "announced"

    data class Announced(val hosts: List<String>, val port: Int, val protocol: Int, val from: String)

    @Volatile
    private var latest: Announced? = null

    /** The last announcement, from memory (see [load] for after a restart). */
    fun current(): Announced? = latest

    /**
     * IPv4 dotted quad or IPv6 hex literal (read as a literal, never looked up), not loopback,
     * unspecified, multicast or IPv6 link-local (no scope to reach it with).
     */
    fun isUsableAddress(s: String): Boolean {
        val v4 = Regex("""^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$""").matchEntire(s)
        if (v4 != null) {
            val o = v4.groupValues.drop(1).map { it.toInt() }
            if (o.any { it > 255 }) return false
            return o[0] != 127 && o[0] != 0 && o[0] < 224
        }
        if (!s.contains(':') || !s.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' || it == ':' }) return false
        // Only hex digits and colons: java.net reads it as an IPv6 literal, with no DNS.
        val a = runCatching { java.net.InetAddress.getByName(s) }.getOrNull() as? java.net.Inet6Address ?: return false
        return !a.isLoopbackAddress && !a.isAnyLocalAddress && !a.isMulticastAddress && !a.isLinkLocalAddress
    }

    /** Tailscale hands out addresses from 100.64.0.0/10 (and fd7a:115c:a1e0::/48). */
    fun isTailscale(host: String): Boolean {
        val o = host.split('.')
        if (o.size == 4) {
            val a = o[0].toIntOrNull() ?: return false
            val b = o[1].toIntOrNull() ?: return false
            return a == 100 && b in 64..127
        }
        return host.lowercase().startsWith("fd7a:115c:a1e0:")
    }

    /**
     * The bus payload, or null when it is not a usable announcement: also when the lume-sidecar
     * speaks another protocol than this app ([SidecarProtocol.VERSION]), which could not connect.
     */
    fun parse(payload: String, from: String): Announced? {
        val j = runCatching { JSONObject(payload) }.getOrNull() ?: return null
        if (j.optInt("protocol", 0) != SidecarProtocol.VERSION.toInt()) return null
        val port = j.optInt("port", 0)
        if (port !in 1..65535) return null
        val arr = j.optJSONArray("host_ips") ?: return null
        val hosts = buildList {
            for (i in 0 until arr.length()) {
                val ip = arr.optString(i, "").trim()
                if (isUsableAddress(ip) && ip !in this && size < MAX_HOSTS) add(ip)
            }
        }
        if (hosts.isEmpty()) return null
        // LAN first: on the same Wi-Fi it is the shorter way.
        val ordered = hosts.filterNot(::isTailscale) + hosts.filter(::isTailscale)
        return Announced(ordered, port, j.optInt("protocol", 0), from)
    }

    /** Takes an announcement heard on the bus: kept in memory and in the app's preferences. */
    fun accept(context: Context, a: Announced) {
        latest = a
        val raw = JSONObject()
            .put("host_ips", JSONArray(a.hosts))
            .put("port", a.port)
            .put("protocol", a.protocol)
            .put("from", a.from)
            .toString()
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY, raw).apply()
    }

    /** The last announcement, also after a restart of the app. */
    fun load(context: Context): Announced? {
        latest?.let { return it }
        val raw = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, null) ?: return null
        val j = runCatching { JSONObject(raw) }.getOrNull() ?: return null
        return parse(raw, j.optString("from", "")).also { latest = it }
    }
}
