package com.lume.connect.sidecar

import android.content.Context
import com.lume.connect.connection.HomeAddress
import org.json.JSONArray
import org.json.JSONObject

/**
 * Where the desktop's Sidecar listens, as it announced on the Lume Connect bus (topic
 * [TOPIC], F49): its LAN and Tailscale addresses and the port. With it the tablet finds the PC
 * over Wi-Fi without anyone typing an address. The last one is kept across restarts of the app.
 *
 * Only home addresses are taken ([HomeAddress]), at most [MAX_HOSTS], and a new one only once the
 * person lets it in ([SidecarAsk]): the bus may come through the relay, and the relay has the
 * token the handshake proves.
 */
object SidecarHosts {
    const val TOPIC = "sidecar_hosts"
    const val MAX_HOSTS = 8
    private const val PREFS = "lume_sidecar_hosts"
    private const val KEY = "announced"
    private const val APPROVED = "approved"
    private const val MAX_APPROVED = 32

    data class Announced(val hosts: List<String>, val port: Int, val protocol: Int, val from: String)

    @Volatile
    private var latest: Announced? = null

    /** The last announcement, from memory (see [load] for after a restart). */
    fun current(): Announced? = latest

    /** Tailscale hands out addresses from 100.64.0.0/10. */
    fun isTailscale(host: String): Boolean =
        HomeAddress.of(host, tailnet = true) != null && HomeAddress.of(host, tailnet = false) == null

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
                val ip = arr.optString(i, "")
                if (HomeAddress.of(ip, tailnet = true) != null && ip !in this && size < MAX_HOSTS) add(ip)
            }
        }
        if (hosts.isEmpty()) return null
        // LAN first: on the same Wi-Fi it is the shorter way.
        val ordered = hosts.filterNot(::isTailscale) + hosts.filter(::isTailscale)
        return Announced(ordered, port, j.optInt("protocol", 0), from)
    }

    /** What of [a] the person has not let in yet; null: nothing new. */
    fun unknown(a: Announced, approved: Set<String>): Announced? =
        a.hosts.filter { place(it, a.port) !in approved }.takeIf { it.isNotEmpty() }?.let { a.copy(hosts = it) }

    fun place(host: String, port: Int) = "$host $port"

    /**
     * Takes from an announcement what the person let in before, and gives back the rest, to be
     * asked for ([SidecarAsk]): it may have come through the relay, and the next session would go
     * there.
     */
    fun hear(context: Context, a: Announced): Announced? {
        val new = unknown(a, approved(context))
        val known = a.hosts - new?.hosts.orEmpty().toSet()
        if (known.isNotEmpty()) use(context, a.copy(hosts = known))
        return new
    }

    /** The person let [a] in. */
    fun approve(context: Context, a: Announced) {
        // The oldest go first: a desktop that moves around does not fill it.
        val all = (approved(context) + a.hosts.map { place(it, a.port) }).toList().takeLast(MAX_APPROVED)
        prefs(context).edit().putString(APPROVED, JSONArray(all).toString()).apply()
        val cur = load(context)?.takeIf { it.port == a.port }?.hosts.orEmpty()
        use(context, a.copy(hosts = (a.hosts + cur).distinct().take(MAX_HOSTS)))
    }

    /** From before there was asking: what the app was using then. */
    private fun approved(context: Context): Set<String> {
        val raw = prefs(context).getString(APPROVED, null)
            ?: return load(context)?.let { a -> a.hosts.map { place(it, a.port) }.toSet() }.orEmpty()
        val arr = runCatching { JSONArray(raw) }.getOrNull() ?: return emptySet()
        return (0 until arr.length()).map(arr::getString).toSet()
    }

    private fun use(context: Context, a: Announced) {
        latest = a
        val raw = JSONObject()
            .put("host_ips", JSONArray(a.hosts))
            .put("port", a.port)
            .put("protocol", a.protocol)
            .put("from", a.from)
            .toString()
        prefs(context).edit().putString(KEY, raw).apply()
    }

    /** The last announcement let in, also after a restart of the app. */
    fun load(context: Context): Announced? {
        latest?.let { return it }
        val raw = prefs(context).getString(KEY, null) ?: return null
        val j = runCatching { JSONObject(raw) }.getOrNull() ?: return null
        return parse(raw, j.optString("from", "")).also { latest = it }
    }

    private fun prefs(c: Context) = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}
