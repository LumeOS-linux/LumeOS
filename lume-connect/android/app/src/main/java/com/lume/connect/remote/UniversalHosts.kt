package com.lume.connect.remote

import android.content.Context
import com.lume.connect.connection.HomeAddress
import com.lume.connect.sidecar.SidecarHosts
import org.json.JSONObject
import java.net.InetAddress

/**
 * Where the desktop waits for this device's Universal Control, as it said on the Lume Connect
 * bus (topic [TOPIC], to this device alone). No address: it does not wait for this device (any
 * more).
 *
 * The bus may come through the relay, so whoever has the relay can say any of this. What stops
 * them is the key of the pair ([com.lume.connect.pair.PairRecord]), which the relay does not have: without it nothing is
 * kept and nothing is dialled. That only addresses of the home network and of Tailscale are taken
 * ([HomeAddress]) is a second barrier.
 */
object UniversalHosts {
    const val TOPIC = "universal_hosts"
    private const val PROTOCOL = 2
    private const val PREFS = "lume_universal_hosts"
    private const val KEY = "announced"
    private const val MAX_RADIO = 4
    private val RADIO = Regex("([0-9A-F]{2}:){5}[0-9A-F]{2}")

    /** [radio]: the desktop's Bluetooth addresses, while it takes the channel by them too. */
    data class Hosts(val hosts: List<InetAddress>, val port: Int, val radio: List<String> = emptyList())

    /** Null: not an announcement this app understands. */
    fun parse(payload: String): Hosts? {
        val j = runCatching { JSONObject(payload) }.getOrNull() ?: return null
        val port = j.optInt("port", 0)
        val arr = j.optJSONArray("host_ips") ?: return null
        if (j.optInt("protocol", 0) != PROTOCOL || port !in 1..65535) return null
        // The home network's first. The desktop names a Tailscale address only if the person
        // turned that on there; whoever else would, does not have the key.
        val said = (0 until arr.length()).map { arr.optString(it, "") }
        val home = said.mapNotNull { HomeAddress.of(it, tailnet = false) }
        val hosts = (home + said.mapNotNull { HomeAddress.of(it, tailnet = true) })
            .distinct().take(SidecarHosts.MAX_HOSTS)
        val air = j.optJSONArray("bluetooth")
        val radio = (0 until (air?.length() ?: 0)).map { air!!.optString(it, "").uppercase() }.filter(RADIO::matches)
        return Hosts(hosts, port, radio.distinct().take(MAX_RADIO))
    }

    /** Where to dial, and with what. Only [of] makes one. */
    class Target private constructor(
        val hosts: List<InetAddress>, val port: Int, val radio: List<String>, val key: ByteArray,
    ) {
        companion object {
            /** Null without a [key], whatever was announced. */
            fun of(payload: String?, key: ByteArray?): Target? {
                if (payload == null || key == null) return null
                val h = parse(payload)?.takeIf { it.hosts.isNotEmpty() || it.radio.isNotEmpty() } ?: return null
                return Target(h.hosts, h.port, h.radio, key)
            }
        }
    }

    fun keep(context: Context, payload: String) =
        prefs(context).edit().putString(KEY, payload).apply()

    fun target(context: Context, key: ByteArray?): Target? = Target.of(prefs(context).getString(KEY, null), key)

    private fun prefs(c: Context) = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}
