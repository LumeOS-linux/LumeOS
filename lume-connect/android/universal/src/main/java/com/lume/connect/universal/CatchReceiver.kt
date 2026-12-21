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
        val port = intent.getIntExtra("port", 0)
        val token = intent.getStringExtra("token")
        val edge = intent.getStringExtra("edge") ?: "left"
        if (port <= 0 || token.isNullOrEmpty()) return
        Catcher.start(context.applicationContext, port, token, edge)
        if (isOrderedBroadcast) setResult(ANSWERED, ANSWER, null)
    }

    companion object {
        /** `am broadcast` prints `Broadcast completed: result=7, data="lume-catch"`. */
        const val ANSWERED = 7
        const val ANSWER = "lume-catch"
    }
}
