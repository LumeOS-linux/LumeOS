package com.lume.routines.automation

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.os.Build
import android.os.IBinder
import android.service.quicksettings.TileService
import androidx.core.app.NotificationCompat
import com.lume.routines.LumeWidgetsApp
import com.lume.routines.R
import com.lume.routines.ui.BlurPanelActivity
import com.lume.routines.ui.MainActivity
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

class LumeRoutinesService : Service() {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var lastNightMode: Int = -1
    private var lastInApp: Boolean? = null

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val app = application as LumeWidgetsApp
            when (intent.action) {
                Intent.ACTION_SCREEN_OFF -> scope.launch { app.controller.onScreenOff() }
                Intent.ACTION_SCREEN_ON -> scope.launch { app.controller.onScreenOn() }
            }
        }
    }

    override fun onCreate() {
        super.onCreate()
        val notif = buildNotification()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(NOTIF_ID, notif)
        }

        lastNightMode = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
        }
        registerReceiver(screenReceiver, filter)

        // Auto-animation in-app loop (mirrors Tasker "Animação em app" profile: 0.3 inside apps, 0 on One UI Home)
        scope.launch {
            val app = application as LumeWidgetsApp
            while (isActive) {
                if (app.store.load().autoAnimationsInApp) {
                    val top = app.lumeClient.exec(
                        "dumpsys activity activities | grep -m1 -E 'mResumedActivity|topResumedActivity'"
                    ).getOrNull().orEmpty()
                    if (top.isNotBlank()) {
                        val onLauncher = top.contains("com.sec.android.app.launcher")
                        val inApp = !onLauncher
                        if (inApp != lastInApp) {
                            lastInApp = inApp
                            app.controller.setAnimScale("animator_duration_scale", if (inApp) 0.3f else 0.0f)
                        }
                    }
                    delay(1_500L)
                } else {
                    lastInApp = null
                    delay(5_000L)
                }
            }
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val night = newConfig.uiMode and Configuration.UI_MODE_NIGHT_MASK
        if (night != lastNightMode) {
            lastNightMode = night
            val isDark = night == Configuration.UI_MODE_NIGHT_YES
            val app = application as LumeWidgetsApp
            scope.launch { app.controller.applyThemeWallpaper(isDark) }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY

    override fun onDestroy() {
        runCatching { unregisterReceiver(screenReceiver) }
        scope.cancel()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun buildNotification(): Notification {
        val pi = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        return NotificationCompat.Builder(this, LumeWidgetsApp.CHANNEL_ROUTINES)
            .setSmallIcon(R.drawable.ic_lume_widgets)
            .setContentTitle("Lume Routines")
            .setContentText("Automações locais prontas (via Lume Connect)")
            .setOngoing(true)
            .setSilent(true)
            .setContentIntent(pi)
            .build()
    }

    companion object {
        private const val NOTIF_ID = 4790
        fun ensureRunning(context: Context) {
            context.startForegroundService(Intent(context, LumeRoutinesService::class.java))
        }
    }
}

class RoutinesBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == Intent.ACTION_BOOT_COMPLETED ||
            intent.action == Intent.ACTION_MY_PACKAGE_REPLACED
        ) {
            runCatching { LumeRoutinesService.ensureRunning(context) }
        }
    }
}

class LumePanelTileService : TileService() {
    override fun onClick() {
        super.onClick()
        val intent = Intent(this, BlurPanelActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val pi = PendingIntent.getActivity(
            this, 10, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startActivityAndCollapse(pi)
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(intent)
        }
    }
}
