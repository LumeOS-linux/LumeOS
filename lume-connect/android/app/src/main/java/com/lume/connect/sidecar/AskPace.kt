package com.lume.connect.sidecar

/**
 * One question at a time, and after a no (or no answer) none for ever longer: whoever has the
 * relay may ask as often as it likes. [now] in ms, of a clock that does not go back, nor stop
 * while the device sleeps. The questions are numbered from after [last]: not from the same place
 * each time the app starts, or a notification of before would answer a question of now.
 */
internal class AskPace(private var last: Int = 0, private val now: () -> Long) {
    private var open = 0
    private var until = 0L
    private var noes = 0
    private var quietUntil = Long.MIN_VALUE

    enum class Answer { YES, NO, LATE }

    /** The number of the question that may be asked now, open for [waitMs]; null: none. */
    @Synchronized
    fun ask(waitMs: Long): Int? {
        if (open != 0 || now() < quietUntil) return null
        last++
        open = last
        until = now() + waitMs
        return open
    }

    /** Past its time by the clock, whether or not a timer has said so yet. */
    @Synchronized
    fun overdue(id: Int) = id != 0 && id == open && now() >= until

    /** [id] is the open question, and still in time. */
    @Synchronized
    fun isOpen(id: Int) = id != 0 && id == open && now() < until

    /** Null: [id] is not the open question (any more). A yes that comes late is none. */
    @Synchronized
    fun answered(id: Int, yes: Boolean): Answer? {
        if (id == 0 || id != open) return null
        val late = overdue(id)
        open = 0
        if (yes && !late) {
            noes = 0
        } else {
            quietUntil = now() + QUIET_MIN[minOf(noes, QUIET_MIN.size - 1)] * 60_000L
            noes++
        }
        return if (late) Answer.LATE else if (yes) Answer.YES else Answer.NO
    }

    companion object {
        private val QUIET_MIN = longArrayOf(1, 5, 30, 120)
    }
}
