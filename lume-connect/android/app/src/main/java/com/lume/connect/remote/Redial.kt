package com.lume.connect.remote

/**
 * When to dial the desktop again: soon after a connection that lasted, ever later while it does
 * not work, and late at once after a refusal, which does not mend itself. A connection that ends
 * right away counts as one that does not work, whoever ended it.
 */
internal class Redial {
    private var tries = 0

    /** The wait after a round, in ms. [upMs]: how long it was connected, null if it was not. */
    fun after(refused: Boolean, upMs: Long?): Long {
        if (upMs != null && upMs >= LASTED_MS) tries = 0
        val wait = if (refused) WAIT_S.last() else WAIT_S[minOf(tries, WAIT_S.size - 1)]
        tries++
        return wait * 1000L
    }

    /** Something changed: the network, or what the desktop says. */
    fun reset() {
        tries = 0
    }

    companion object {
        const val LASTED_MS = 10_000L
        private val WAIT_S = longArrayOf(1, 2, 5, 15, 60, 300)
    }
}
