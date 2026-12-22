package com.lume.routines.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.view.View
import android.widget.RemoteViews
import com.lume.routines.LumeWidgetsApp
import com.lume.routines.R
import com.lume.routines.ui.AnimTypePickerActivity
import com.lume.routines.ui.BlurPanelActivity
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import java.util.Locale
import kotlin.math.roundToInt

object WidgetActions {
    const val TOGGLE_AIRPLANE_OFF = "com.lume.routines.TOGGLE_AIRPLANE_OFF"
    const val TOGGLE_POWERSAVE_OFF = "com.lume.routines.TOGGLE_POWERSAVE_OFF"
    const val SET_RES_720 = "com.lume.routines.SET_RES_720"
    const val SET_RES_1080 = "com.lume.routines.SET_RES_1080"
    const val SET_RES_3K = "com.lume.routines.SET_RES_3K"
    const val SET_HZ_60 = "com.lume.routines.SET_HZ_60"
    const val SET_HZ_120 = "com.lume.routines.SET_HZ_120"
    const val TOGGLE_5G = "com.lume.routines.TOGGLE_5G"
    const val TOGGLE_ADB_WIFI = "com.lume.routines.TOGGLE_ADB_WIFI"
    const val ANIM_STEP_PREFIX = "com.lume.routines.ANIM_STEP_"
    const val ANIM_MINUS = "com.lume.routines.ANIM_MINUS"
    const val ANIM_PLUS = "com.lume.routines.ANIM_PLUS"
}

private val widgetScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

private fun actionIntent(context: Context, action: String, reqCode: Int): PendingIntent {
    val i = Intent(context, WidgetActionReceiver::class.java).apply { this.action = action }
    return PendingIntent.getBroadcast(
        context,
        reqCode,
        i,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
}

private fun activityIntent(context: Context, cls: Class<*>, reqCode: Int): PendingIntent {
    val i = Intent(context, cls).apply {
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
    }
    return PendingIntent.getActivity(
        context,
        reqCode,
        i,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
}

object WidgetUpdater {
    private const val COLOR_TEXT_ON = 0xFFF6F8FD.toInt()
    private const val COLOR_SUB_ON = 0xCCF2F4F7.toInt()
    private const val COLOR_TEXT_MUTED = 0x94E2E8F0.toInt()

    private val animSegmentIds = intArrayOf(
        R.id.seg_1, R.id.seg_2, R.id.seg_3, R.id.seg_4, R.id.seg_5,
        R.id.seg_6, R.id.seg_7, R.id.seg_8, R.id.seg_9, R.id.seg_10
    )

    fun refreshAll(context: Context) {
        widgetScope.launch {
            val app = context.applicationContext as LumeWidgetsApp
            val mgr = AppWidgetManager.getInstance(context)
            updateScreenOff(context, app, mgr)
            updateDisplay(context, app, mgr)
            updateNetwork(context, app, mgr)
            updateAdbWifi(context, app, mgr)
            updateAnimations(context, app, mgr)
            updatePanel(context, mgr)
        }
    }

    suspend fun updateScreenOff(context: Context, app: LumeWidgetsApp, mgr: AppWidgetManager) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, ScreenOffWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val cfg = app.store.load()
        val rv = RemoteViews(context.packageName, R.layout.widget_screen_off)

        rv.setInt(
            R.id.orb_left,
            "setBackgroundResource",
            if (cfg.airplaneOnScreenOff) R.drawable.bg_orb_on else R.drawable.bg_orb_off
        )
        rv.setTextViewText(R.id.sub_left, if (cfg.airplaneOnScreenOff) "Ativo" else "Desligado")
        rv.setTextColor(R.id.sub_left, if (cfg.airplaneOnScreenOff) COLOR_SUB_ON else COLOR_TEXT_MUTED)
        rv.setOnClickPendingIntent(R.id.btn_left, actionIntent(context, WidgetActions.TOGGLE_AIRPLANE_OFF, 101))

        rv.setInt(
            R.id.orb_right,
            "setBackgroundResource",
            if (cfg.powerSaveOnScreenOff) R.drawable.bg_orb_on else R.drawable.bg_orb_off
        )
        rv.setTextViewText(R.id.sub_right, if (cfg.powerSaveOnScreenOff) "Ativo" else "Desligado")
        rv.setTextColor(R.id.sub_right, if (cfg.powerSaveOnScreenOff) COLOR_SUB_ON else COLOR_TEXT_MUTED)
        rv.setOnClickPendingIntent(R.id.btn_right, actionIntent(context, WidgetActions.TOGGLE_POWERSAVE_OFF, 102))

        ids.forEach { mgr.updateAppWidget(it, rv) }
    }

    suspend fun updateDisplay(context: Context, app: LumeWidgetsApp, mgr: AppWidgetManager) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, DisplayWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val st = runCatching { app.controller.readDisplay() }.getOrNull()
        val w = st?.width ?: 1080
        val hz = st?.refreshHz ?: 120
        val resLabel = when {
            w <= 760 -> "720p"
            w <= 1120 -> "1080p"
            else -> "3K"
        }
        val rv = RemoteViews(context.packageName, R.layout.widget_display)
        rv.setTextViewText(R.id.display_status, "$resLabel • $hz Hz")

        fun styleSeg(id: Int, active: Boolean) {
            rv.setInt(id, "setBackgroundResource", if (active) R.drawable.bg_seg_active else R.drawable.bg_seg_idle)
            rv.setTextColor(id, if (active) COLOR_TEXT_ON else COLOR_TEXT_MUTED)
        }
        styleSeg(R.id.btn_720p, resLabel == "720p")
        styleSeg(R.id.btn_1080p, resLabel == "1080p")
        styleSeg(R.id.btn_3k, resLabel == "3K")
        styleSeg(R.id.btn_60hz, hz <= 60)
        styleSeg(R.id.btn_120hz, hz > 60)

        rv.setOnClickPendingIntent(R.id.btn_720p, actionIntent(context, WidgetActions.SET_RES_720, 201))
        rv.setOnClickPendingIntent(R.id.btn_1080p, actionIntent(context, WidgetActions.SET_RES_1080, 202))
        rv.setOnClickPendingIntent(R.id.btn_3k, actionIntent(context, WidgetActions.SET_RES_3K, 203))
        rv.setOnClickPendingIntent(R.id.btn_60hz, actionIntent(context, WidgetActions.SET_HZ_60, 204))
        rv.setOnClickPendingIntent(R.id.btn_120hz, actionIntent(context, WidgetActions.SET_HZ_120, 205))
        ids.forEach { mgr.updateAppWidget(it, rv) }
    }

    suspend fun updateNetwork(context: Context, app: LumeWidgetsApp, mgr: AppWidgetManager) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, NetworkWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val is5g = runCatching { app.controller.is5GAllowed() }.getOrDefault(false)
        val rv = RemoteViews(context.packageName, R.layout.widget_compact)
        rv.setImageViewResource(R.id.widget_icon, R.drawable.ic_w_signal)
        rv.setInt(R.id.widget_orb, "setBackgroundResource", if (is5g) R.drawable.bg_orb_on else R.drawable.bg_orb_off)
        rv.setTextViewText(R.id.widget_title, "Rede")
        rv.setTextViewText(R.id.widget_value, if (is5g) "5G + 4G" else "Só 4G")
        rv.setTextColor(R.id.widget_value, if (is5g) COLOR_SUB_ON else COLOR_TEXT_MUTED)
        rv.setViewVisibility(R.id.widget_dot, View.VISIBLE)
        rv.setInt(R.id.widget_dot, "setBackgroundResource", if (is5g) R.drawable.bg_dot_on else R.drawable.bg_dot_off)
        rv.setOnClickPendingIntent(R.id.widget_root, actionIntent(context, WidgetActions.TOGGLE_5G, 301))
        ids.forEach { mgr.updateAppWidget(it, rv) }
    }

    suspend fun updateAdbWifi(context: Context, app: LumeWidgetsApp, mgr: AppWidgetManager) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, AdbWifiWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val st = runCatching { app.controller.readAdbWifi() }.getOrNull()
        val on = st?.enabled == true
        val rv = RemoteViews(context.packageName, R.layout.widget_compact)
        rv.setImageViewResource(R.id.widget_icon, R.drawable.ic_w_terminal)
        rv.setInt(R.id.widget_orb, "setBackgroundResource", if (on) R.drawable.bg_orb_on else R.drawable.bg_orb_off)
        rv.setTextViewText(R.id.widget_title, "ADB Wi-Fi")
        rv.setTextViewText(R.id.widget_value, if (on) ":${st?.port ?: "ON"}" else "Desligado")
        rv.setTextColor(R.id.widget_value, if (on) COLOR_SUB_ON else COLOR_TEXT_MUTED)
        rv.setViewVisibility(R.id.widget_dot, View.VISIBLE)
        rv.setInt(R.id.widget_dot, "setBackgroundResource", if (on) R.drawable.bg_dot_on else R.drawable.bg_dot_off)
        rv.setOnClickPendingIntent(R.id.widget_root, actionIntent(context, WidgetActions.TOGGLE_ADB_WIFI, 401))
        ids.forEach { mgr.updateAppWidget(it, rv) }
    }

    fun updatePanel(context: Context, mgr: AppWidgetManager) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, PanelWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val rv = RemoteViews(context.packageName, R.layout.widget_compact)
        rv.setImageViewResource(R.id.widget_icon, R.drawable.ic_w_panel)
        rv.setInt(R.id.widget_orb, "setBackgroundResource", R.drawable.bg_orb_off)
        rv.setTextViewText(R.id.widget_title, "Lume Painel")
        rv.setTextViewText(R.id.widget_value, "Abrir blur")
        rv.setTextColor(R.id.widget_value, COLOR_TEXT_MUTED)
        rv.setViewVisibility(R.id.widget_dot, View.GONE)
        rv.setOnClickPendingIntent(R.id.widget_root, activityIntent(context, BlurPanelActivity::class.java, 601))
        ids.forEach { mgr.updateAppWidget(it, rv) }
    }

    suspend fun updateAnimations(context: Context, app: LumeWidgetsApp, mgr: AppWidgetManager) {
        val ids = mgr.getAppWidgetIds(ComponentName(context, AnimationsWidgetProvider::class.java))
        if (ids.isEmpty()) return
        val target = app.store.selectedAnimWidgetType
        val scales = runCatching { app.controller.readAnimScales() }.getOrNull()
        val rawVal = when (target) {
            "window" -> scales?.window ?: 0.5f
            "transition" -> scales?.transition ?: 0.5f
            "animator" -> scales?.animator ?: 0.3f
            else -> scales?.animator ?: 0.5f
        }
        val step = (rawVal * 10f).roundToInt().coerceIn(1, 10)
        val typeLabel = when (target) {
            "window" -> "Janela"
            "transition" -> "Transição"
            "animator" -> "Animator"
            else -> "Todos"
        }

        val rv = RemoteViews(context.packageName, R.layout.widget_animations)
        rv.setTextViewText(R.id.anim_type_label, typeLabel)
        rv.setTextViewText(R.id.anim_value_pill, String.format(Locale.US, "%.1f×", step / 10f))
        rv.setOnClickPendingIntent(
            R.id.btn_anim_type,
            activityIntent(context, AnimTypePickerActivity::class.java, 500)
        )
        rv.setOnClickPendingIntent(R.id.btn_anim_minus, actionIntent(context, WidgetActions.ANIM_MINUS, 501))
        rv.setOnClickPendingIntent(R.id.btn_anim_plus, actionIntent(context, WidgetActions.ANIM_PLUS, 502))

        for (i in 1..10) {
            val viewId = animSegmentIds[i - 1]
            val bg = when {
                i == step -> R.drawable.bg_step_head
                i < step -> R.drawable.bg_step_filled
                else -> R.drawable.bg_step_empty
            }
            rv.setInt(viewId, "setBackgroundResource", bg)
            rv.setOnClickPendingIntent(
                viewId,
                actionIntent(context, "${WidgetActions.ANIM_STEP_PREFIX}$i", 510 + i)
            )
        }

        ids.forEach { mgr.updateAppWidget(it, rv) }
    }
}

class WidgetActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val pending = goAsync()
        val app = context.applicationContext as LumeWidgetsApp
        val mgr = AppWidgetManager.getInstance(context)
        val action = intent.action.orEmpty()
        widgetScope.launch {
            try {
                when {
                    action == WidgetActions.TOGGLE_AIRPLANE_OFF -> {
                        val cur = app.store.load().airplaneOnScreenOff
                        app.store.setAirplaneOnScreenOff(!cur)
                        WidgetUpdater.updateScreenOff(context, app, mgr)
                    }
                    action == WidgetActions.TOGGLE_POWERSAVE_OFF -> {
                        val cur = app.store.load().powerSaveOnScreenOff
                        app.store.setPowerSaveOnScreenOff(!cur)
                        WidgetUpdater.updateScreenOff(context, app, mgr)
                    }
                    action == WidgetActions.SET_RES_720 -> {
                        app.controller.setResolution(720)
                        WidgetUpdater.updateDisplay(context, app, mgr)
                    }
                    action == WidgetActions.SET_RES_1080 -> {
                        app.controller.setResolution(1080)
                        WidgetUpdater.updateDisplay(context, app, mgr)
                    }
                    action == WidgetActions.SET_RES_3K -> {
                        app.controller.setResolution(1440)
                        WidgetUpdater.updateDisplay(context, app, mgr)
                    }
                    action == WidgetActions.SET_HZ_60 -> {
                        app.controller.setRefreshRate(60)
                        WidgetUpdater.updateDisplay(context, app, mgr)
                    }
                    action == WidgetActions.SET_HZ_120 -> {
                        app.controller.setRefreshRate(120)
                        WidgetUpdater.updateDisplay(context, app, mgr)
                    }
                    action == WidgetActions.TOGGLE_5G -> {
                        app.controller.toggle5G()
                        WidgetUpdater.updateNetwork(context, app, mgr)
                    }
                    action == WidgetActions.TOGGLE_ADB_WIFI -> {
                        app.controller.toggleAdbWifi()
                        WidgetUpdater.updateAdbWifi(context, app, mgr)
                    }
                    action.startsWith(WidgetActions.ANIM_STEP_PREFIX) -> {
                        val step = action.removePrefix(WidgetActions.ANIM_STEP_PREFIX).toIntOrNull()?.coerceIn(1, 10)
                        if (step != null) {
                            app.controller.setAnimTargetScale(app.store.selectedAnimWidgetType, step / 10f)
                            WidgetUpdater.updateAnimations(context, app, mgr)
                        }
                    }
                    action == WidgetActions.ANIM_MINUS || action == WidgetActions.ANIM_PLUS -> {
                        val target = app.store.selectedAnimWidgetType
                        val scales = runCatching { app.controller.readAnimScales() }.getOrNull()
                        val curVal = when (target) {
                            "window" -> scales?.window ?: 0.5f
                            "transition" -> scales?.transition ?: 0.5f
                            "animator" -> scales?.animator ?: 0.3f
                            else -> scales?.animator ?: 0.5f
                        }
                        val curStep = (curVal * 10f).roundToInt().coerceIn(1, 10)
                        val nextStep = (curStep + if (action == WidgetActions.ANIM_PLUS) 1 else -1).coerceIn(1, 10)
                        app.controller.setAnimTargetScale(target, nextStep / 10f)
                        WidgetUpdater.updateAnimations(context, app, mgr)
                    }
                }
            } finally {
                pending.finish()
            }
        }
    }
}

class ScreenOffWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        WidgetUpdater.refreshAll(context)
    }
}

class DisplayWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        WidgetUpdater.refreshAll(context)
    }
}

class NetworkWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        WidgetUpdater.refreshAll(context)
    }
}

class AdbWifiWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        WidgetUpdater.refreshAll(context)
    }
}

class AnimationsWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        WidgetUpdater.refreshAll(context)
    }
}

class PanelWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        WidgetUpdater.refreshAll(context)
    }
}
