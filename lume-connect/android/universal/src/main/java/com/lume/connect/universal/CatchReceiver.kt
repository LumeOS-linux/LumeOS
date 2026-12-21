package com.lume.connect.universal

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Started by lume-universal with `am broadcast` (shell only: it requires
 * `android.permission.DUMP`) when a button held on the device moves: it puts up the
 * [Catcher] strip.
 *
 * A broadcast, not an activity: starting an activity mid-gesture makes it the top task for
 * a moment, and whatever the user is dragging reacts to that. Measured on the Tab S7 (One UI
 * 6, 21/12): the Edge Panel closes, and a page swipe on the home screen snaps back.
 * A receiver changes no task and no focus.
 *
 * The answer ([ANSWERED], [ANSWER]) tells the daemon that this app catches this way; an app
 * without the receiver leaves the broadcast unanswered (`result=0`).
 */
class CatchReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val req = CatchRequest.parse(
            intent.getIntExtra("port", 0),
            intent.getStringExtra("token"),
            intent.getStringExtra("edge"),
        ) ?: return
        Catcher.start(context.applicationContext, req.port, req.token, req.edge)
        if (isOrderedBroadcast) setResult(ANSWERED, ANSWER, null)
    }

    companion object {
        /** `am broadcast` prints `Broadcast completed: result=7, data="lume-catch"`. */
        const val ANSWERED = 7
        const val ANSWER = "lume-catch"
    }
}

/** What lume-universal asks for: the bridge's port on the device, a token, the facing edge. */
internal data class CatchRequest(val port: Int, val token: String, val edge: String) {
    companion object {
        private val EDGES = setOf("left", "right", "top", "bottom")
        private val TOKEN = Regex("^[0-9a-f]{32}$")

        /** `null` for anything lume-universal does not send (no answer: no catcher). */
        fun parse(port: Int, token: String?, edge: String?): CatchRequest? {
            if (port !in 1..65535 || token == null || !TOKEN.matches(token)) return null
            return CatchRequest(port, token, edge?.takeIf { it in EDGES } ?: "left")
        }
    }
}
