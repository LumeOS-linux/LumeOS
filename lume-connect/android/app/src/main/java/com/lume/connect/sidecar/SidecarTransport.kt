package com.lume.connect.sidecar

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject

/**
 * How this tablet reaches the Sidecar: by cable only (USB, `adb reverse`), by Wi-Fi only (LAN or
 * Tailscale) or by whichever answers first. Chosen here or in the desktop's Settings, for this
 * device: the hello carries the choice and when it was made, the host keeps the newer one per
 * device (`sidecar.json`, `transport.<device_id>`) and sends it back, and the app takes it unless
 * its own is newer: on a tie the desktop's holds, as on the host (`transport.rs`, `settle`).
 */
object SidecarTransport {
    private const val PREFS = "lume_sidecar_transport"
    private const val KEY_CHOICE = "transport"
    private const val KEY_AT = "changed_at_ms"

    enum class Choice(val key: String, val label: String) {
        AUTO("auto", "Automático"),
        USB("usb", "Cabo (USB)"),
        WIFI("wifi", "Wi-Fi");

        companion object {
            fun of(key: String?): Choice? = entries.firstOrNull { it.key == key?.trim()?.lowercase() }
        }
    }

    /** A choice and when it was made (ms since the epoch; 0 = never chosen, the default). */
    data class Kept(val choice: Choice, val changedAtMs: Long) {
        fun toJson(): JSONObject = JSONObject().put("transport", choice.key).put("changed_at_ms", changedAtMs)
    }

    private val DEFAULT = Kept(Choice.AUTO, 0)

    @Volatile
    private var latest: Kept? = null

    private val _state = MutableStateFlow(DEFAULT)

    /** The choice in force, for a screen to show (also one taken from the host meanwhile). */
    val state: StateFlow<Kept> = _state.asStateFlow()

    @Volatile
    private var prefs: SharedPreferences? = null

    /** The `transport` object of a hello, or null when there is none or it names no choice. */
    fun parse(j: JSONObject?): Kept? {
        val choice = Choice.of(j?.optString("transport", "")) ?: return null
        return Kept(choice, j?.optLong("changed_at_ms", 0L)?.coerceAtLeast(0L) ?: 0L)
    }

    /** The hosts to dial under [choice]: only the cable, everything but the cable, or all of them. */
    fun filter(hosts: List<String>, choice: Choice): List<String> = when (choice) {
        Choice.AUTO -> hosts
        Choice.USB -> hosts.filter { it == SidecarTargets.USB_HOST }
        Choice.WIFI -> hosts.filter { it != SidecarTargets.USB_HOST }
    }

    /**
     * Whether the host's choice [theirs] holds over this app's [mine]: unless this one is newer.
     * On a tie (the same time, or both never chosen, 0) the desktop's holds, as on the host.
     */
    fun hostHolds(theirs: Kept, mine: Kept): Boolean = theirs.changedAtMs >= mine.changedAtMs

    /** The choice in force, from memory (see [load] for after a restart). */
    fun current(): Kept = latest ?: DEFAULT

    /** The kept choice, also after a restart of the app. */
    fun load(context: Context): Kept {
        val p = prefs ?: context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE).also { prefs = it }
        latest?.let { return it }
        val kept = Choice.of(p.getString(KEY_CHOICE, null))?.let { Kept(it, p.getLong(KEY_AT, 0L)) } ?: DEFAULT
        latest = kept
        _state.value = kept
        return kept
    }

    /** The user picked [choice] on this tablet, now. */
    fun choose(context: Context, choice: Choice, nowMs: Long = System.currentTimeMillis()): Kept {
        load(context)
        val kept = Kept(choice, nowMs)
        store(kept)
        return kept
    }

    /**
     * The host answered with the choice it holds for this device: taken unless this one is newer
     * ([hostHolds]). True when it changed what this app does.
     */
    fun adopt(theirs: Kept?): Boolean {
        theirs ?: return false
        val mine = current()
        if (!hostHolds(theirs, mine) || theirs == mine) return false
        store(theirs)
        return theirs.choice != mine.choice
    }

    private fun store(kept: Kept) {
        latest = kept
        _state.value = kept
        prefs?.edit()?.putString(KEY_CHOICE, kept.choice.key)?.putLong(KEY_AT, kept.changedAtMs)?.apply()
    }
}
