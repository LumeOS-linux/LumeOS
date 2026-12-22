package com.lume.connect.remote

import android.content.Context
import com.lume.connect.sidecar.SidecarHosts
import org.json.JSONObject

/**
 * Where the desktop waits for this device's Universal Control, as it said on the Lume Connect
 * bus (topic [TOPIC], to this device alone). No address: it does not wait for this device (any
 * more). A wrong address is harmless: whoever is there has to prove the pairing first.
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
            .filter(SidecarHosts::isUsableAddress).distinct().take(SidecarHosts.MAX_HOSTS)
        return Hosts(hosts, port)
    }

    fun keep(context: Context, payload: String) =
        prefs(context).edit().putString(KEY, payload).apply()

    fun load(context: Context): Hosts? = prefs(context).getString(KEY, null)?.let(::parse)

    private fun prefs(c: Context) = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}
