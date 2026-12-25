package com.lume.connect.service

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import com.lume.connect.LumeApp
import com.lume.connect.inuse.InUseReceiver
import com.lume.connect.inuse.Turn
import com.lume.connect.inuse.Use
import com.lume.connect.ui.MainActivity
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch

/** The app's one persistent service: the link with the computer, and the routines. */
class LumeForegroundService : Service() {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    override fun onCreate() {
        super.onCreate()
        val app = application as LumeApp
        val initialNotif = buildNotification("Iniciando conexão…")
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(NOTIF_ID, initialNotif, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(NOTIF_ID, initialNotif)
        }

        app.connectionManager.start()
        app.universal.start()
        if (app.runsRoutines) app.routines.engine.start()

        scope.launch {
            app.connectionManager.connectionState.combine(app.inUse.universal) { st, turn -> st to turn }.collectLatest { (st, turn) ->
                val text = if (st.connected) {
                    "Conectado (${st.transport}) • ${st.onlineDevices.size} aparelho(s)"
                } else {
                    st.statusLabel
                }
                val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
                if (app.inUse.shown(Use.UNIVERSAL)) nm.notify(NOTIF_ID, buildNotification(text, turn))
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        return START_STICKY
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val night = newConfig.uiMode and Configuration.UI_MODE_NIGHT_MASK
        (application as LumeApp).routines.engine.onNightMode(night == Configuration.UI_MODE_NIGHT_YES)
    }

    override fun onDestroy() {
        (application as LumeApp).routines.engine.stop()
        (application as LumeApp).universal.stop()
        scope.cancel()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun buildNotification(text: String, universal: Turn? = null): Notification {
        val inUse = (application as LumeApp).inUse
        if (universal != null) {
            return inUse.fill(NotificationCompat.Builder(this, LumeApp.CHANNEL_DAEMON), Use.UNIVERSAL, universal).build()
        }
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        return NotificationCompat.Builder(this, LumeApp.CHANNEL_DAEMON)
            .setSmallIcon(com.lume.brand.R.drawable.ic_lume_notification)
            .setContentTitle("Lume")
            .setContentText(text)
            .setOngoing(true)
            .setSilent(true)
            .setContentIntent(openIntent)
            .setDeleteIntent(InUseReceiver.intent(this, Use.UNIVERSAL, InUseReceiver.GONE))
            .build()
    }

    companion object {
        private val NOTIF_ID = Use.UNIVERSAL.id

        fun ensureRunning(context: Context) {
            val intent = Intent(context, LumeForegroundService::class.java)
            context.startForegroundService(intent)
        }
    }
}
