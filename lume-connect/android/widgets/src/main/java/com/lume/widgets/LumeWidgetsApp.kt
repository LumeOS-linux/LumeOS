package com.lume.widgets

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import com.lume.connect.sdk.LumeClient
import com.lume.widgets.automation.RoutinesStore
import com.lume.widgets.automation.SystemController

class LumeWidgetsApp : Application() {

    lateinit var lumeClient: LumeClient
        private set
    lateinit var store: RoutinesStore
        private set
    lateinit var controller: SystemController
        private set

    override fun onCreate() {
        super.onCreate()
        createNotificationChannels()

        lumeClient = LumeClient(this)
        store = RoutinesStore(this)
        controller = SystemController(this, lumeClient, store)
    }

    private fun createNotificationChannels() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val ch = NotificationChannel(
            CHANNEL_ROUTINES,
            "Lume Routines",
            NotificationManager.IMPORTANCE_MIN
        ).apply {
            description = "Automações locais (tela apagada, tema e animações)"
            setShowBadge(false)
        }
        nm.createNotificationChannel(ch)
    }

    companion object {
        const val CHANNEL_ROUTINES = "lume_routines"
    }
}
