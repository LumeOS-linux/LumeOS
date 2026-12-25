package com.lume.connect.inuse

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.IBinder
import android.os.Parcel
import android.os.SystemClock
import android.util.Log
import androidx.core.app.NotificationCompat
import com.lume.connect.LumeApp
import com.lume.connect.connection.LumeConnectionManager
import com.lume.connect.remote.Inject
import com.lume.connect.remote.UniversalLink
import com.lume.connect.remote.UniversalState
import com.lume.connect.sidecar.SidecarActivity
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * Says while the computer uses this device, and lets the person end it from there, network or not:
 * one silent notification for each [Use].
 */
class InUse(private val context: Context) {
    private val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
    private val prefs = context.getSharedPreferences("lume_in_use", Context.MODE_PRIVATE)
    private val uses = Uses()
    private val turns = UniversalTurns()
    private var mirror: IBinder? = null

    private val _universal = MutableStateFlow<Turn?>(null)

    /** For the service, whose notification it goes in. */
    val universal: StateFlow<Turn?> = _universal.asStateFlow()

    private val _now = MutableStateFlow<Set<Use>>(emptySet())

    /** What the computer uses at this moment: of Universal Control the visits only. */
    val now: StateFlow<Set<Use>> = _now.asStateFlow()

    private fun now(use: Use, on: Boolean) = _now.update { if (on) it + use else it - use }

    init {
        // Of a process that ended: nothing it told of is on.
        listOf(Use.SIDECAR, Use.MIRROR).forEach { nm.cancel(it.id) }
    }

    fun start(scope: CoroutineScope, link: UniversalLink, bus: LumeConnectionManager) {
        scope.launch {
            bus.connectionState.collect { st ->
                val name = st.onlineDevices.firstOrNull { it.role == "desktop" }?.name?.let(::plain).orEmpty()
                if (name.isNotEmpty() && name != desktop()) {
                    prefs.edit().putString(DESKTOP, name).apply()
                    universal(link.state.value)
                }
            }
        }
        scope.launch { link.state.collect(::universal) }
    }

    /** The desktop by the name it last gave itself. */
    fun desktop(): String = prefs.getString(DESKTOP, "").orEmpty()

    @Synchronized
    private fun universal(s: UniversalState) {
        val waits = s.possible && s.wanted
        val paused = waits && s.inject == Inject.PAUSED
        val active = waits && s.connected && s.inject != Inject.NONE && !paused
        val road = if (s.cable) Road.CABLE else if (s.far) Road.TAILNET else Road.WIFI
        val turn = turns.at(SystemClock.elapsedRealtime(), active, paused)?.let { Turn(it, desktop(), road, paused) }
        uses.set(Use.UNIVERSAL, turn)
        _universal.value = turn
        now(Use.UNIVERSAL, s.visited)
    }

    fun sidecar(turn: Turn?) = put(Use.SIDECAR, turn)

    /**
     * The mirror runs outside the app, and [binder] is its end of it: it dies with the mirror, however
     * that ends. False: dead already.
     */
    @Synchronized
    fun mirror(binder: IBinder, turn: Turn): Boolean {
        if (runCatching { binder.linkToDeath({ mirrorOver(binder) }, 0) }.isFailure) return false
        mirror = binder
        put(Use.MIRROR, turn)
        return true
    }

    @Synchronized
    private fun mirrorOver(binder: IBinder) {
        if (mirror !== binder) return
        mirror = null
        put(Use.MIRROR, null)
    }

    private fun put(use: Use, turn: Turn?) {
        uses.set(use, turn)
        now(use, turn != null)
        if (turn == null) {
            nm.cancel(use.id)
        } else if (uses.shown(use)) {
            nm.notify(use.id, of(use, turn))
        }
    }

    /** Whether the person has not swiped it away in this turn. */
    fun shown(use: Use) = uses.shown(use)

    fun dismissed(use: Use) = uses.dismissed(use)

    fun off(use: Use) {
        Log.i(TAG, "$use ended from its notification")
        when (use) {
            Use.UNIVERSAL -> app().universal.pause(true)
            Use.SIDECAR -> SidecarActivity.end()
            Use.MIRROR -> synchronized(this) { mirror }?.let(::endMirror)
        }
    }

    fun again() = app().universal.pause(false)

    /** Its notification goes when it has really ended ([mirrorOver]). */
    private fun endMirror(binder: IBinder) {
        val data = Parcel.obtain()
        try {
            data.writeInterfaceToken(MIRROR)
            binder.transact(MIRROR_END, data, null, IBinder.FLAG_ONEWAY)
        } catch (e: android.os.RemoteException) {
            mirrorOver(binder)
        } finally {
            data.recycle()
        }
    }

    private fun app() = context.applicationContext as LumeApp

    private fun of(use: Use, turn: Turn): Notification =
        fill(NotificationCompat.Builder(context, LumeApp.CHANNEL_IN_USE), use, turn).build()

    fun fill(n: NotificationCompat.Builder, use: Use, turn: Turn): NotificationCompat.Builder = n
        .setSmallIcon(com.lume.brand.R.drawable.ic_lume_notification)
        .setContentTitle(if (turn.paused) use.paused else use.on)
        .setContentText(turn.line())
        .setOngoing(true)
        .setSilent(true)
        .setShowWhen(false)
        .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        .setContentIntent(open())
        .setDeleteIntent(InUseReceiver.intent(context, use, InUseReceiver.GONE))
        .addAction(
            if (turn.paused) NotificationCompat.Action(0, "Religar", InUseReceiver.intent(context, use, InUseReceiver.AGAIN))
            else NotificationCompat.Action(0, "Desativar", InUseReceiver.intent(context, use, InUseReceiver.OFF)),
        )

    /** The app as it was left: with the Sidecar up, the Sidecar. */
    private fun open(): PendingIntent = PendingIntent.getActivity(
        context, 0, context.packageManager.getLaunchIntentForPackage(context.packageName) ?: Intent(),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    companion object {
        private const val TAG = "LumeInUse"
        private const val DESKTOP = "desktop"
        private const val MIRROR = "com.lume.mirror.IMirror"
        private const val MIRROR_END = 1
        private const val NAME_MAX = 64

        /** A name from outside, for a single line. */
        fun plain(name: String): String = name.filterNot { it.isISOControl() || it.category == CharCategory.FORMAT }.trim().take(NAME_MAX)
    }
}

/** What the person did to a notification of [InUse]. Of this app only. */
class InUseReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val uses = (context.applicationContext as LumeApp).inUse
        val use = Use.entries.firstOrNull { it.name == intent.getStringExtra(USE) } ?: return
        when (intent.action) {
            OFF -> uses.off(use)
            AGAIN -> uses.again()
            GONE -> uses.dismissed(use)
        }
    }

    companion object {
        const val OFF = "off"
        const val AGAIN = "again"
        const val GONE = "gone"
        private const val USE = "use"

        fun intent(context: Context, use: Use, action: String): PendingIntent = PendingIntent.getBroadcast(
            context, use.id, Intent(context, InUseReceiver::class.java).setAction(action).putExtra(USE, use.name),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }
}
