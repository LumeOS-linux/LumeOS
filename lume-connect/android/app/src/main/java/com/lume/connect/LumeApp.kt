package com.lume.connect

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import com.lume.connect.connection.LumeConnectionManager
import com.lume.connect.connection.LumeSettings
import com.lume.connect.health.SystemHealthChecker
import com.lume.connect.shizuku.ShizukuManager
import com.lume.connect.widget.LumeConnectWidgets
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

class LumeApp : Application() {

    private val appScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    lateinit var settings: LumeSettings
        private set
    lateinit var shizukuManager: ShizukuManager
        private set
    lateinit var connectionManager: LumeConnectionManager
        private set
    lateinit var healthChecker: SystemHealthChecker
        private set

    override fun onCreate() {
        super.onCreate()
        createNotificationChannels()

        settings = LumeSettings(this)
        val isSidecarStandalone = BuildConfig.APPLICATION_ID != "com.lume.connect"
        shizukuManager = ShizukuManager(this).apply {
            // Never bind a second Shizuku UserService from a side-by-side dev build,
            // otherwise it fights with the installed production `com.lume.connect` bridge.
            if (!isSidecarStandalone) init()
        }
        connectionManager = LumeConnectionManager(this, settings, shizukuManager)
        healthChecker = SystemHealthChecker(this, shizukuManager, connectionManager)

        if (!isSidecarStandalone) {
            appScope.launch {
                connectionManager.connectionState.collect {
                    LumeConnectWidgets.refreshAll(this@LumeApp)
                }
            }
        }
    }

    private fun createNotificationChannels() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val daemon = NotificationChannel(
            CHANNEL_DAEMON,
            "Lume Connect Daemon",
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description = "Conexão persistente com o PC e bridge modular"
            setShowBadge(false)
        }
        nm.createNotificationChannel(daemon)
    }

    companion object {
        const val CHANNEL_DAEMON = "lume_daemon"
    }
}
