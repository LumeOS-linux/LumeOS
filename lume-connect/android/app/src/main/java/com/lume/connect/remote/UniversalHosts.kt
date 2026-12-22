package com.lume.connect.remote

import android.content.Context
import com.lume.connect.sidecar.SidecarHosts
import org.json.JSONObject

/**
 * Where the desktop waits for this device's Universal Control, as it said on the Lume Connect
 * bus (topic [TOPIC], to this device alone). No address: it does not wait for this device (any
 * more).
 *
 * The bus may come through the relay, so whoever has the relay can say any of this. What stops
 * them is the key of the pair ([PairKey]), which the relay does not have: without it nothing is
 * kept and nothing is dialled. That only private IPv4 addresses are taken is a second barrier.
 */
object UniversalHosts {
    const val TOPIC = "universal_hosts"
    private const val PROTOCOL = 1
    private const val PREFS = "lume_universal_hosts"
    private const val KEY = "announced"

    data class Hosts(val hosts: List<String>, val port: Int)

    /** Null: not an announcement this app understands. */
    fun parse(payload: String): Hosts? {
        val j = runCatching { JSONObject(payload) }.getOrNull() ?: return null
        val port = j.optInt("port", 0)
        val arr = j.optJSONArray("host_ips") ?: return null
        if (j.optInt("protocol", 0) != PROTOCOL || port !in 1..65535) return null
        val hosts = (0 until arr.length()).map { arr.optString(it, "").trim() }
            .filter(::isHomeAddress).distinct().take(SidecarHosts.MAX_HOSTS)
        return Hosts(hosts, port)
    }

    /**
     * RFC 1918 alone, which is all the desktop listens on. Not Tailscale's 100.64.0.0/10, not
     * link-local, no IPv6, no name.
     */
    fun isHomeAddress(s: String): Boolean {
        if (!Regex("""\d{1,3}(\.\d{1,3}){3}""").matches(s) || !SidecarHosts.isUsableAddress(s)) return false
        val (a, b) = s.split('.').map(String::toInt)
        return a == 10 || (a == 172 && b in 16..31) || (a == 192 && b == 168)
    }

    /** Where to dial, and with what. Only [of] makes one. */
    class Target private constructor(val hosts: List<String>, val port: Int, val key: String) {
        companion object {
            /** Null without a [key], whatever was announced. */
            fun of(payload: String?, key: String?): Target? {
                if (payload == null || key.isNullOrEmpty()) return null
                val h = parse(payload)?.takeIf { it.hosts.isNotEmpty() } ?: return null
                return Target(h.hosts, h.port, key)
            }
        }
    }

    fun keep(context: Context, payload: String) =
        prefs(context).edit().putString(KEY, payload).apply()

    fun target(context: Context, key: String?): Target? = Target.of(prefs(context).getString(KEY, null), key)

    private fun prefs(c: Context) = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}
