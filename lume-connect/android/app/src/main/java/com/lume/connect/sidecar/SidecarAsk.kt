package com.lume.connect.sidecar

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.SystemClock
import android.util.Log
import androidx.core.app.NotificationCompat
import com.lume.connect.LumeApp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Asks the person before the Sidecar goes where a message of the Lume Connect channel says: that
 * message proves the token at most, and the relay has the token. A notification and nothing more:
 * no screen opens by itself, over another app or over the lock. The cable (`adb`) does not pass
 * here. One question at a time ([AskPace]).
 */
class SidecarAsk(private val context: Context, private val scope: CoroutineScope) {
    private val pace = AskPace(SystemClock::elapsedRealtime)
    private val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager

    private class Asked(val id: Int, val yes: () -> Unit, val no: (String) -> Unit)

    @Volatile
    private var asked: Asked? = null

    /** Addresses the person said no to: not asked for again while the app runs. */
    private val refused = mutableSetOf<String>()

    /** A desktop wants this screen. [open] starts the session; [answer] tells the desktop. */
    fun offer(from: String, hosts: List<String>, open: Intent, answer: (accepted: Boolean, error: String?) -> Unit) {
        val id = begin({ answer(true, null) }, { answer(false, it) }, OFFER_MS) ?: return answer(false, "not asked: another question is open or was just refused")
        open.putExtra(EXTRA_ASK, id)
        val tap = PendingIntent.getActivity(context, id, open, FLAGS)
        show(id, tap, "Abrir", "Abrir o Sidecar?", "«${plain(from)}» quer usar esta tela, por ${hosts.joinToString()}. Abra só se foi você que pediu no computador.")
    }

    /** The desktop says it is at an address not let in yet ([SidecarHosts.hear]). */
    fun hosts(new: SidecarHosts.Announced) {
        val places = new.hosts.map { SidecarHosts.place(it, new.port) }
        if (synchronized(refused) { refused.containsAll(places) }) return
        val id = begin(
            { SidecarHosts.approve(context, new) },
            { why -> if (why == REFUSED) synchronized(refused) { refused += places } },
            HOSTS_MS,
        ) ?: return
        show(id, reply(id, true), "Permitir", "O computador mudou de endereço?", "«${plain(new.from)}» diz que agora está em ${new.hosts.joinToString()}. Permita só se reconhecer o endereço da sua rede.")
    }

    /** The person answered [id], here or by opening the session. False: it was over already. */
    fun answered(id: Int, yes: Boolean, why: String = REFUSED): Boolean {
        if (!pace.answered(id, yes)) return false
        val a = asked?.takeIf { it.id == id }
        asked = null
        nm.cancel(TAG, NOTIF_ID)
        if (yes) a?.yes?.invoke() else a?.no?.invoke(why)
        return true
    }

    private fun begin(yes: () -> Unit, no: (String) -> Unit, waitMs: Long): Int? {
        // Nowhere to ask: the answer is no.
        if (!nm.areNotificationsEnabled()) return null
        val id = pace.ask() ?: return null
        asked = Asked(id, yes, no)
        scope.launch {
            delay(waitMs)
            answered(id, false, "nobody answered on the device")
        }
        return id
    }

    private fun show(id: Int, yes: PendingIntent, label: String, title: String, text: String) {
        val n = NotificationCompat.Builder(context, LumeApp.CHANNEL_ASK)
            .setSmallIcon(com.lume.brand.R.drawable.ic_lume_notification)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(text))
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setDeleteIntent(reply(id, false))
            // Never answered from the lock screen.
            .addAction(NotificationCompat.Action.Builder(0, label, yes).setAuthenticationRequired(true).build())
            .addAction(0, "Agora não", reply(id, false))
            .build()
        nm.notify(TAG, NOTIF_ID, n)
        Log.i(TAG, "asked ($id): $title")
    }

    private fun reply(id: Int, yes: Boolean): PendingIntent = PendingIntent.getBroadcast(
        context, id * 2 + (if (yes) 1 else 0),
        Intent(context, SidecarAskReceiver::class.java).putExtra(EXTRA_ASK, id).putExtra(EXTRA_YES, yes),
        FLAGS,
    )

    /** What the other side calls itself: not to be trusted, not even to be a name. */
    private fun plain(s: String) = s.filter { it.isLetterOrDigit() || it in " -_." }.take(40).ifBlank { "Computador" }

    companion object {
        private const val TAG = "SidecarAsk"
        private const val NOTIF_ID = 4785
        internal const val EXTRA_ASK = "ask"
        internal const val EXTRA_YES = "yes"
        internal const val REFUSED = "refused on the device"
        /** The desktop waits a little longer than this for the answer (`lumed`). */
        private const val OFFER_MS = 60_000L
        private const val HOSTS_MS = 600_000L
        private const val FLAGS = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_ONE_SHOT
    }
}

class SidecarAskReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        (context.applicationContext as LumeApp).sidecarAsk
            .answered(intent.getIntExtra(SidecarAsk.EXTRA_ASK, 0), intent.getBooleanExtra(SidecarAsk.EXTRA_YES, false))
    }
}
