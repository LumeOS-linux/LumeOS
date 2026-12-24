package com.lume.connect.inuse

/** What of this device the computer uses, each with its own notification. */
enum class Use(val id: Int, val on: String, val paused: String) {
    /** In the notification of the service that dials it ([com.lume.connect.service.LumeForegroundService]). */
    UNIVERSAL(4780, "Controle universal ativo", "Controle universal pausado"),
    SIDECAR(4791, "Sidecar ativo", ""),
    MIRROR(4792, "Espelho ativo", ""),
}

enum class Road(val label: String) {
    CABLE("Cabo"),
    WIFI("Wi‑Fi"),
    TAILNET("Tailscale"),
    RELAY("Internet"),
}

/** One turn of a [Use]. [since] tells it from the next one. */
data class Turn(val since: Long, val host: String, val road: Road?, val paused: Boolean = false) {
    fun line(): String = listOfNotNull(host.ifBlank { "Seu computador" }, road?.label?.takeIf { !paused }).joinToString(" · ")
}

/** What is on, and what the person swiped away: that comes back with the next turn, not before. */
class Uses {
    private val on = mutableMapOf<Use, Turn>()
    private val gone = mutableMapOf<Use, Long>()
    private val none = mutableSetOf<Use>()

    @Synchronized
    fun turn(use: Use): Turn? = on[use]

    @Synchronized
    fun set(use: Use, turn: Turn?) {
        if (turn == null) on -= use else on[use] = turn
        if (turn != null && gone[use] != turn.since) {
            gone -= use
            none -= use
        }
    }

    /** Android 14 lets the person dismiss an ongoing one. */
    @Synchronized
    fun dismissed(use: Use) {
        none += use
        on[use]?.let { gone[use] = it.since }
    }

    @Synchronized
    fun shown(use: Use): Boolean = use !in none
}

/** The turns of Universal Control: the way to the desktop drops and comes back within one. */
class UniversalTurns {
    private var since: Long? = null
    private var lost: Long? = null
    private var paused = false

    /** When the one of [now] began, null if there is none. */
    fun at(now: Long, active: Boolean, paused: Boolean): Long? {
        if (!active && !paused) {
            if (lost == null) lost = now
            return null
        }
        val over = lost?.let { now - it >= SAME_MS } == true
        if (since == null || over || (this.paused && !paused)) since = now
        lost = null
        this.paused = paused
        return since
    }

    companion object {
        const val SAME_MS = 60_000L
    }
}
