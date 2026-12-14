package com.lume.connect.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.view.View
import android.widget.RemoteViews
import com.lume.connect.LumeApp
import com.lume.connect.R
import com.lume.connect.ui.MainActivity
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

object ConnectWidgetActions {
    const val SWITCH_PC = "com.lume.connect.widget.SWITCH_PC"
    const val SWITCH_PHONE = "com.lume.connect.widget.SWITCH_PHONE"
    const val SWITCH_TAB = "com.lume.connect.widget.SWITCH_TAB"
    const val TOGGLE_CLIPSYNC = "com.lume.connect.widget.TOGGLE_CLIPSYNC"
}

private val connectWidgetScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

private fun widgetActionIntent(context: Context, action: String, reqCode: Int): PendingIntent {
    val i = Intent(context, ConnectWidgetActionReceiver::class.java).apply { this.action = action }
    return PendingIntent.getBroadcast(
        context,
        reqCode,
        i,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
}

private fun openAppIntent(context: Context, reqCode: Int): PendingIntent {
    val i = Intent(context, MainActivity::class.java).apply {
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
    }
    return PendingIntent.getActivity(
        context,
        reqCode,
        i,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
}

object LumeConnectWidgets {
    private const val COLOR_TEXT_ON = 0xFFF6F8FD.toInt()
    private const val COLOR_TEXT_MUTED = 0x94E2E8F0.toInt()
    private const val COLOR_GREEN = 0xFF3CC685.toInt()

    fun refreshAll(context: Context) {
        val app = context.applicationContext as? LumeApp ?: return
        val mgr = AppWidgetManager.getInstance(context)
        updateBuds(context, app, mgr)
        updateClipSync(context, app, mgr)
    }

    fun updateBuds(context: Context, app: LumeApp, mgr: AppWidgetManager, optimisticTarget: String? = null) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, BudsWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val st = app.connectionManager.connectionState.value
        val prefs = context.getSharedPreferences("lume_connect_prefs", Context.MODE_PRIVATE)
        val rawWith = (optimisticTarget ?: st.headsetWith).ifBlank {
            prefs.getString("last_headset_target", "pc").orEmpty()
        }
        val withDev = rawWith.lowercase()
        val isPc = withDev == "pc" || withDev == "desktop"
        val isPhone = withDev == "phone"
        val isTab = withDev == "tab" || withDev == "tablet"

        val rv = RemoteViews(context.packageName, R.layout.widget_buds)
        val badgeText = when {
            isPc -> "Desktop"
            isPhone -> "Phone"
            isTab -> "Tablet"
            st.connected -> "Online"
            else -> "Offline"
        }
        rv.setTextViewText(R.id.buds_status_text, badgeText)
        rv.setInt(
            R.id.buds_status_pill,
            "setBackgroundResource",
            if (st.connected) R.drawable.bg_green_pill else R.drawable.bg_muted_pill
        )
        rv.setViewVisibility(R.id.buds_status_dot, if (st.connected) View.VISIBLE else View.GONE)
        rv.setTextColor(R.id.buds_status_text, if (st.connected) COLOR_GREEN else COLOR_TEXT_MUTED)

        fun styleSeg(id: Int, active: Boolean) {
            rv.setInt(id, "setBackgroundResource", if (active) R.drawable.bg_seg_active else R.drawable.bg_seg_idle)
            rv.setTextColor(id, if (active) COLOR_TEXT_ON else COLOR_TEXT_MUTED)
        }
        styleSeg(R.id.btn_buds_pc, isPc)
        styleSeg(R.id.btn_buds_phone, isPhone)
        styleSeg(R.id.btn_buds_tab, isTab)

        rv.setOnClickPendingIntent(R.id.btn_buds_pc, widgetActionIntent(context, ConnectWidgetActions.SWITCH_PC, 701))
        rv.setOnClickPendingIntent(R.id.btn_buds_phone, widgetActionIntent(context, ConnectWidgetActions.SWITCH_PHONE, 702))
        rv.setOnClickPendingIntent(R.id.btn_buds_tab, widgetActionIntent(context, ConnectWidgetActions.SWITCH_TAB, 703))
        rv.setOnClickPendingIntent(R.id.buds_status_pill, openAppIntent(context, 704))

        ids.forEach { mgr.updateAppWidget(it, rv) }
    }

    fun updateClipSync(context: Context, app: LumeApp, mgr: AppWidgetManager) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, ClipSyncWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val cfg = app.settings.load()
        val st = app.connectionManager.connectionState.value
        val active = cfg.clipSyncEnabled && st.connected

        val rv = RemoteViews(context.packageName, R.layout.widget_clipsync)
        rv.setInt(
            R.id.clipsync_orb,
            "setBackgroundResource",
            if (cfg.clipSyncEnabled) R.drawable.bg_orb_on else R.drawable.bg_orb_off
        )
        val transportLabel = when (st.transport) {
            "vps" -> "WSS"
            "tailscale" -> "Tailscale"
            "bluetooth" -> "Bluetooth"
            else -> "Offline"
        }
        rv.setTextViewText(R.id.clipsync_title, "ClipSync • Desktop")
        rv.setTextViewText(
            R.id.clipsync_sub,
            when {
                !cfg.clipSyncEnabled -> "Paused • tap to resume"
                st.connected -> "$transportLabel active • tap to pause"
                else -> "Reconnecting…"
            }
        )
        rv.setTextColor(R.id.clipsync_sub, if (active) Color.parseColor("#CCF2F4F7") else COLOR_TEXT_MUTED)
        rv.setInt(
            R.id.clipsync_pill,
            "setBackgroundResource",
            if (active) R.drawable.bg_green_pill else R.drawable.bg_muted_pill
        )
        rv.setViewVisibility(R.id.clipsync_dot, if (active) View.VISIBLE else View.GONE)
        rv.setTextViewText(R.id.clipsync_badge, if (cfg.clipSyncEnabled) (if (st.connected) "ON" else "WAIT") else "OFF")
        rv.setTextColor(R.id.clipsync_badge, if (active) COLOR_GREEN else COLOR_TEXT_MUTED)

        rv.setOnClickPendingIntent(R.id.clipsync_root, widgetActionIntent(context, ConnectWidgetActions.TOGGLE_CLIPSYNC, 710))
        rv.setOnClickPendingIntent(R.id.clipsync_pill, openAppIntent(context, 711))

        ids.forEach { mgr.updateAppWidget(it, rv) }
    }
}

class ConnectWidgetActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val pending = goAsync()
        val app = context.applicationContext as LumeApp
        connectWidgetScope.launch {
            try {
                val mgr = AppWidgetManager.getInstance(context)
                val prefs = context.getSharedPreferences("lume_connect_prefs", Context.MODE_PRIVATE)
                when (intent.action) {
                    ConnectWidgetActions.SWITCH_PC -> {
                        prefs.edit().putString("last_headset_target", "pc").apply()
                        LumeConnectWidgets.updateBuds(context, app, mgr, optimisticTarget = "pc")
                        app.connectionManager.switchHeadset("pc")
                    }
                    ConnectWidgetActions.SWITCH_PHONE -> {
                        prefs.edit().putString("last_headset_target", "phone").apply()
                        LumeConnectWidgets.updateBuds(context, app, mgr, optimisticTarget = "phone")
                        app.connectionManager.switchHeadset("phone")
                    }
                    ConnectWidgetActions.SWITCH_TAB -> {
                        prefs.edit().putString("last_headset_target", "tablet").apply()
                        LumeConnectWidgets.updateBuds(context, app, mgr, optimisticTarget = "tablet")
                        app.connectionManager.switchHeadset("tablet")
                    }
                    ConnectWidgetActions.TOGGLE_CLIPSYNC -> {
                        val cur = app.settings.load()
                        app.settings.save(cur.copy(clipSyncEnabled = !cur.clipSyncEnabled))
                    }
                }
                LumeConnectWidgets.refreshAll(context)
            } finally {
                pending.finish()
            }
        }
    }
}

class BudsWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        LumeConnectWidgets.refreshAll(context)
    }
}

class ClipSyncWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        LumeConnectWidgets.refreshAll(context)
    }
}
