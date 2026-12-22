package com.lume.connect.sidecar

/**
 * One question at a time, and after a no (or no answer) none for ever longer: whoever has the
 * relay may ask as often as it likes. [now] in ms, of a clock that does not go back.
 */
internal class AskPace(private val now: () -> Long) {
    private var open = 0
    private var last = 0
    private var noes = 0
    private var quietUntil = Long.MIN_VALUE

    /** The number of the question that may be asked now; null: none. */
    @Synchronized
    fun ask(): Int? {
        if (open != 0 || now() < quietUntil) return null
        last++
        open = last
        return open
    }

    /** False: [id] is not the open question (any more). */
    @Synchronized
    fun answered(id: Int, yes: Boolean): Boolean {
        if (id == 0 || id != open) return false
        open = 0
        if (yes) {
            noes = 0
        } else {
            quietUntil = now() + QUIET_MIN[minOf(noes, QUIET_MIN.size - 1)] * 60_000L
            noes++
        }
        return true
    }

    companion object {
        private val QUIET_MIN = longArrayOf(1, 5, 30, 120)
    }
}
