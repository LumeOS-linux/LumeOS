package com.lume.routines.automation

import android.app.WallpaperManager
import android.content.Context
import android.graphics.BitmapFactory
import com.lume.connect.sdk.LumeClient
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

data class AdbWifiState(val enabled: Boolean, val port: Int?)
data class DisplayState(val width: Int, val refreshHz: Int)
data class AnimScales(val window: Float, val transition: Float, val animator: Float) {
    fun summary(): String {
        fun fmt(v: Float) = if (v == v.toInt().toFloat()) v.toInt().toString() else String.format("%.1f", v)
        return "${fmt(window)} · ${fmt(transition)} · ${fmt(animator)}"
    }
}

/**
 * Executes all system automations via `lumeClient.exec(...)` — zero Shizuku boilerplate here!
 * All privileged calls go over the signature-protected AIDL bridge into `com.lume.connect`.
 */
class SystemController(
    private val context: Context,
    private val lume: LumeClient,
    private val store: RoutinesStore
) {
    // 1. ADB Wi-Fi (Adb_Widget.prj.xml)
    suspend fun readAdbWifi(): AdbWifiState {
        val out = lume.exec(
            """e=$(settings get global adb_wifi_enabled); p=$(awk '${'$'}4=="0A" && ${'$'}8==2000 {split(${'$'}2,a,":"); print a[2]; exit}' /proc/net/tcp6 /proc/net/tcp 2>/dev/null); [ -n "${'$'}p" ] && p=$((16#${'$'}p)); echo "${'$'}e|${'$'}p""""
        ).getOrNull().orEmpty()
        val parts = out.trim().split('|')
        val enabled = parts.firstOrNull() == "1"
        val port = parts.getOrNull(1)?.toIntOrNull()?.takeIf { it > 0 }
        return AdbWifiState(enabled, port)
    }

    suspend fun toggleAdbWifi(): AdbWifiState {
        val cur = readAdbWifi()
        val want = if (cur.enabled) 0 else 1
        lume.exec(
            """settings put global adb_wifi_enabled $want; i=0; while [ $want = 1 ] && [ ${'$'}i -lt 15 ]; do p=$(awk '${'$'}4=="0A" && ${'$'}8==2000 {split(${'$'}2,a,":"); print a[2]; exit}' /proc/net/tcp6 /proc/net/tcp 2>/dev/null); [ -n "${'$'}p" ] && break; sleep 0.2; i=$((i+1)); done"""
        )
        return readAdbWifi()
    }

    // 2. Network 5G / 4G (Rede_Widget.prj.xml)
    suspend fun is5GAllowed(): Boolean {
        val out = lume.exec("cmd phone get-allowed-network-types-for-users -s 0").getOrNull().orEmpty()
        return out.contains("NR")
    }

    suspend fun toggle5G(): Boolean {
        val cur5g = is5GAllowed()
        val mask = if (cur5g) MASK_4G_ONLY else MASK_5G_AND_4G
        lume.exec("for s in 0 1; do cmd phone set-allowed-network-types-for-users -s \$s $mask >/dev/null 2>&1; done")
        return is5GAllowed()
    }

    // 3. Display resolution & refresh rate (Tela_Widget.prj.xml)
    suspend fun readDisplay(): DisplayState {
        val out = lume.exec(
            """P=$(wm size | sed -n 's/Physical size: //p'); O=$(wm size | sed -n 's/Override size: //p'); C=${'$'}{O:-${'$'}P}; cw=$(echo ${'$'}C | cut -dx -f1); m=$(settings get secure refresh_rate_mode); echo "${'$'}cw|${'$'}m""""
        ).getOrNull().orEmpty()
        val parts = out.trim().split('|')
        val w = parts.firstOrNull()?.toIntOrNull() ?: 1080
        val hz = if (parts.getOrNull(1) == "0") 60 else 120
        return DisplayState(w, hz)
    }

    suspend fun setResolution(targetWidth: Int): DisplayState {
        lume.exec(
            """
            P=$(wm size | sed -n 's/Physical size: //p')
            O=$(wm size | sed -n 's/Override size: //p')
            C=${'$'}{O:-${'$'}P}
            cw=$(echo ${'$'}C | cut -dx -f1)
            pw=$(echo ${'$'}P | cut -dx -f1)
            ph=$(echo ${'$'}P | cut -dx -f2)
            PD=$(wm density | sed -n 's/Physical density: //p')
            OD=$(wm density | sed -n 's/Override density: //p')
            cd=${'$'}{OD:-${'$'}PD}
            nd=$((cd * $targetWidth / cw))
            if [ $targetWidth = ${'$'}pw ]; then wm size reset; else wm size ${targetWidth}x$((ph * $targetWidth / pw)); fi
            wm density ${'$'}nd
            """.trimIndent()
        )
        return readDisplay()
    }

    suspend fun setRefreshRate(hz: Int): DisplayState {
        val mode = if (hz <= 60) 0 else 1
        lume.exec("settings put secure refresh_rate_mode $mode")
        return readDisplay()
    }

    // 4. Animations (Animacoes.prj.xml)
    suspend fun readAnimScales(): AnimScales {
        val out = lume.exec(
            """echo "$(settings get global window_animation_scale)|$(settings get global transition_animation_scale)|$(settings get global animator_duration_scale)""""
        ).getOrNull().orEmpty()
        val p = out.trim().split('|')
        fun f(i: Int) = p.getOrNull(i)?.toFloatOrNull() ?: 1f
        return AnimScales(f(0), f(1), f(2))
    }

    suspend fun setAnimScale(key: String, value: Float) {
        val v = String.format(java.util.Locale.US, "%.1f", value)
        lume.exec("settings put global $key $v")
    }

    suspend fun setAnimTargetScale(target: String, value: Float): AnimScales {
        val clamped = (kotlin.math.round(value * 10f) / 10f).coerceIn(0.1f, 1.0f)
        val v = String.format(java.util.Locale.US, "%.1f", clamped)
        val cmd = when (target) {
            "window" -> "settings put global window_animation_scale $v"
            "transition" -> "settings put global transition_animation_scale $v"
            "animator" -> "settings put global animator_duration_scale $v"
            else -> "settings put global window_animation_scale $v && " +
                "settings put global transition_animation_scale $v && " +
                "settings put global animator_duration_scale $v"
        }
        lume.exec(cmd)
        return readAnimScales()
    }

    suspend fun cycleAnimationPreset(): AnimScales {
        val cur = readAnimScales()
        val next = when {
            cur.animator <= 0.05f -> 0.3f
            cur.animator <= 0.35f -> 0.5f
            cur.animator <= 0.6f -> 1.0f
            else -> 0.0f
        }
        val v = String.format(java.util.Locale.US, "%.1f", next)
        lume.exec(
            "settings put global window_animation_scale $v && " +
                "settings put global transition_animation_scale $v && " +
                "settings put global animator_duration_scale $v"
        )
        return readAnimScales()
    }

    // 5. Screen-off automations (Tela_Apagada.prj.xml)
    suspend fun onScreenOff() {
        val cfg = store.load()
        if (cfg.airplaneOnScreenOff) {
            val cur = lume.exec("settings get global airplane_mode_on").getOrNull()?.trim()
            if (cur == "0") {
                if (lume.exec("cmd connectivity airplane-mode enable").isSuccess) {
                    store.appliedAirplaneByUs = true
                }
            }
        }
        if (cfg.powerSaveOnScreenOff) {
            val cur = lume.exec("settings get global low_power").getOrNull()?.trim()
            if (cur != "1") {
                if (lume.exec("cmd power set-mode 1").isSuccess) {
                    store.appliedPowerSaveByUs = true
                }
            }
        }
    }

    suspend fun onScreenOn() {
        if (store.appliedAirplaneByUs) {
            lume.exec("cmd connectivity airplane-mode disable")
            store.appliedAirplaneByUs = false
        }
        if (store.appliedPowerSaveByUs) {
            lume.exec("cmd power set-mode 0")
            store.appliedPowerSaveByUs = false
        }
    }

    // 6. Theme Wallpaper (Wallpaper_Tema.prj.xml)
    suspend fun applyThemeWallpaper(isDark: Boolean): Boolean = withContext(Dispatchers.IO) {
        val cfg = store.load()
        if (!cfg.themeWallpaperEnabled) return@withContext false
        val path = if (isDark) cfg.darkWallpaperPath else cfg.lightWallpaperPath
        val file = File(path)
        if (!file.exists()) return@withContext false
        runCatching {
            val bmp = BitmapFactory.decodeFile(file.absolutePath) ?: return@runCatching false
            WallpaperManager.getInstance(context).setBitmap(bmp)
            true
        }.getOrDefault(false)
    }

    suspend fun isBridgeReady(): Boolean = lume.isPrivilegedReady()
    suspend fun switchHeadset(target: String): String = lume.switchHeadset(target).getOrElse { it.message.orEmpty() }
    suspend fun connectionStatusJson(): String = lume.getConnectionStatusJson().getOrElse { "{}" }

    companion object {
        private const val MASK_4G_ONLY = "1001101001110000111"
        private const val MASK_5G_AND_4G = "11001101001110000111"
    }
}
