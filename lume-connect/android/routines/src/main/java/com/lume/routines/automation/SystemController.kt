package com.lume.routines.automation

import android.app.WallpaperManager
import android.content.Context
import android.graphics.BitmapFactory
import com.lume.routines.PrivilegedShell
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.util.Locale
import java.io.File

data class AdbWifiState(val enabled: Boolean, val port: Int?)
data class DisplayState(val width: Int, val refreshHz: Int)
data class AnimScales(val window: Float, val transition: Float, val animator: Float) {
    fun summary(): String {
        fun fmt(v: Float) = if (v == v.toInt().toFloat()) v.toInt().toString() else String.format(Locale.US, "%.1f", v)
        return "${fmt(window)} · ${fmt(transition)} · ${fmt(animator)}"
    }
}

/**
 * What the routines read and change on the system, through the shell at uid 2000. A read that
 * failed is null, never a guess.
 */
class SystemController(
    private val context: Context,
    private val shell: PrivilegedShell,
    private val store: RoutinesStore
) {
    /** One step of the screen going off or on at a time. */
    private val steps = Mutex()

    /** The screen went off with the network in use: the airplane mode is still to come. Under [steps]. */
    private var waits = false

    // 1. ADB Wi-Fi
    suspend fun readAdbWifi(): AdbWifiState? {
        val out = shell.exec(
            """e=$(settings get global adb_wifi_enabled); p=$(awk '${'$'}4=="0A" && ${'$'}8==2000 {split(${'$'}2,a,":"); print a[2]; exit}' /proc/net/tcp6 /proc/net/tcp 2>/dev/null); [ -n "${'$'}p" ] && p=$((16#${'$'}p)); echo "${'$'}e|${'$'}p""""
        ).getOrNull() ?: return null
        val parts = out.trim().split('|')
        val enabled = parts.firstOrNull() == "1"
        val port = parts.getOrNull(1)?.toIntOrNull()?.takeIf { it > 0 }
        return AdbWifiState(enabled, port)
    }

    suspend fun toggleAdbWifi(): AdbWifiState? {
        val cur = readAdbWifi() ?: return null
        val want = if (cur.enabled) 0 else 1
        shell.exec(
            """settings put global adb_wifi_enabled $want; i=0; while [ $want = 1 ] && [ ${'$'}i -lt 15 ]; do p=$(awk '${'$'}4=="0A" && ${'$'}8==2000 {split(${'$'}2,a,":"); print a[2]; exit}' /proc/net/tcp6 /proc/net/tcp 2>/dev/null); [ -n "${'$'}p" ] && break; sleep 0.2; i=$((i+1)); done"""
        )
        return readAdbWifi()
    }

    // 2. Network 5G / 4G
    suspend fun is5GAllowed(): Boolean? {
        val out = shell.exec("cmd phone get-allowed-network-types-for-users -s 0").getOrNull() ?: return null
        return out.contains("NR")
    }

    suspend fun toggle5G(): Boolean? {
        val cur5g = is5GAllowed() ?: return null
        val mask = if (cur5g) MASK_4G_ONLY else MASK_5G_AND_4G
        shell.exec("for s in 0 1; do cmd phone set-allowed-network-types-for-users -s \$s $mask >/dev/null 2>&1; done")
        return is5GAllowed()
    }

    // 3. Display resolution & refresh rate
    suspend fun readDisplay(): DisplayState? {
        val out = shell.exec(
            """P=$(wm size | sed -n 's/Physical size: //p'); O=$(wm size | sed -n 's/Override size: //p'); C=${'$'}{O:-${'$'}P}; cw=$(echo ${'$'}C | cut -dx -f1); m=$(settings get secure refresh_rate_mode); echo "${'$'}cw|${'$'}m""""
        ).getOrNull() ?: return null
        val parts = out.trim().split('|')
        val w = parts.firstOrNull()?.toIntOrNull() ?: return null
        val hz = if (parts.getOrNull(1) == "0") 60 else 120
        return DisplayState(w, hz)
    }

    suspend fun setResolution(targetWidth: Int): DisplayState? {
        shell.exec(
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

    suspend fun setRefreshRate(hz: Int): DisplayState? {
        val mode = if (hz <= 60) 0 else 1
        shell.exec("settings put secure refresh_rate_mode $mode")
        return readDisplay()
    }

    // 4. Animations
    suspend fun readAnimScales(): AnimScales? {
        val out = shell.exec(
            """echo "$(settings get global window_animation_scale)|$(settings get global transition_animation_scale)|$(settings get global animator_duration_scale)""""
        ).getOrNull() ?: return null
        val p = out.trim().split('|')
        fun f(i: Int) = p.getOrNull(i)?.toFloatOrNull() ?: 1f
        return AnimScales(f(0), f(1), f(2))
    }

    suspend fun setAnimatorScale(value: Float): Boolean {
        val v = String.format(Locale.US, "%.1f", value)
        return shell.exec("settings put global animator_duration_scale $v").isSuccess
    }

    suspend fun setAnimTargetScale(target: String, value: Float): AnimScales? {
        val clamped = (kotlin.math.round(value * 10f) / 10f).coerceIn(0.1f, 1.0f)
        val v = String.format(Locale.US, "%.1f", clamped)
        val cmd = when (target) {
            "window" -> "settings put global window_animation_scale $v"
            "transition" -> "settings put global transition_animation_scale $v"
            "animator" -> "settings put global animator_duration_scale $v"
            else -> "settings put global window_animation_scale $v && " +
                "settings put global transition_animation_scale $v && " +
                "settings put global animator_duration_scale $v"
        }
        // Chosen by hand while "faster in apps" runs: it is what to go back to afterwards.
        if (shell.exec(cmd).isSuccess && target != "window" && target != "transition" && store.animatorBeforeAuto != null) {
            store.animatorBeforeAuto = clamped
        }
        return readAnimScales()
    }

    // 5. Screen-off automations
    /**
     * What is turned on here is noted first, to be undone by [onScreenOn] even by another process;
     * what was on already, or could not be read, is left alone. [held], asked here so that
     * [airplane] cannot see it otherwise: something uses the network, and the airplane mode is
     * for [airplane] to turn on later.
     */
    suspend fun onScreenOff(held: () -> Boolean = { false }) = steps.withLock {
        waits = held()
        if (!waits) turnAirplaneOn()
        if (store.load().powerSaveOnScreenOff && isOff(POWER_SAVE)) {
            store.appliedPowerSaveByUs = true
            if (shell.exec("cmd power set-mode 1").isFailure && isOff(POWER_SAVE)) store.appliedPowerSaveByUs = false
        }
    }

    /**
     * Nothing uses the network and the screen is off: the airplane mode [onScreenOff] left for
     * later, if it did. [still]: asked again once nothing else is on its way.
     */
    suspend fun airplane(still: () -> Boolean) = steps.withLock {
        if (waits && still()) {
            waits = false
            // Begun, it is seen through: half of it would be undone by nobody.
            withContext(NonCancellable) { turnAirplaneOn() }
        }
    }

    /** A command that failed may have worked, with its answer lost: owed back unless it reads as off. */
    private suspend fun turnAirplaneOn() {
        if (store.load().airplaneOnScreenOff && isOff(AIRPLANE)) {
            store.appliedAirplaneByUs = true
            if (shell.exec("cmd connectivity airplane-mode enable").isFailure && isOff(AIRPLANE)) store.appliedAirplaneByUs = false
        }
    }

    /** False while something is still to be undone. */
    suspend fun onScreenOn(): Boolean = steps.withLock {
        waits = false
        if (store.appliedAirplaneByUs && shell.exec("cmd connectivity airplane-mode disable").isSuccess) {
            store.appliedAirplaneByUs = false
        }
        if (store.appliedPowerSaveByUs && shell.exec("cmd power set-mode 0").isSuccess) {
            store.appliedPowerSaveByUs = false
        }
        !store.appliedAirplaneByUs && !store.appliedPowerSaveByUs
    }

    /** A setting never written reads "null", which is off. */
    private suspend fun isOff(key: String): Boolean =
        shell.exec("settings get global $key").getOrNull()?.trim().let { it == "0" || it == "null" }

    // 6. Theme Wallpaper
    suspend fun applyThemeWallpaper(isDark: Boolean): Boolean = withContext(Dispatchers.IO) {
        val cfg = store.load()
        if (!cfg.themeWallpaperEnabled) return@withContext false
        val path = if (isDark) cfg.darkWallpaperPath else cfg.lightWallpaperPath
        val file = File(path)
        if (!file.exists()) return@withContext false
        runCatching {
            val bmp = BitmapFactory.decodeFile(file.absolutePath) ?: return@runCatching false
            WallpaperManager.getInstance(context).setBitmap(bmp)
            store.wallpaperIsDark = isDark
            true
        }.getOrDefault(false)
    }

    /** The package in front, or null when it could not be read. */
    suspend fun appInFront(): String? = frontPackage(
        shell.exec("dumpsys activity activities | grep -m1 -E 'mResumedActivity|topResumedActivity'").getOrNull().orEmpty()
    )

    suspend fun isReady(): Boolean = shell.isReady()

    companion object {
        private val FRONT = Regex("\\s([A-Za-z][\\w.]*)/")

        internal fun frontPackage(line: String): String? = FRONT.find(line)?.groupValues?.get(1)

        private const val AIRPLANE = "airplane_mode_on"
        private const val POWER_SAVE = "low_power"
        private const val MASK_4G_ONLY = "1001101001110000111"
        private const val MASK_5G_AND_4G = "11001101001110000111"
    }
}
