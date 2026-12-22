package com.lume.routines.automation

import android.content.Context

data class RoutinesPrefs(
    val airplaneOnScreenOff: Boolean,
    val powerSaveOnScreenOff: Boolean,
    val autoAnimationsInApp: Boolean,
    val themeWallpaperEnabled: Boolean,
    val darkWallpaperPath: String,
    val lightWallpaperPath: String
)

class RoutinesStore(context: Context) {
    private val prefs = context.getSharedPreferences("lume_routines_prefs", Context.MODE_PRIVATE)

    fun load(): RoutinesPrefs = RoutinesPrefs(
        airplaneOnScreenOff = prefs.getBoolean("airplane_screen_off", false),
        powerSaveOnScreenOff = prefs.getBoolean("powersave_screen_off", false),
        autoAnimationsInApp = prefs.getBoolean("auto_anim_in_app", false),
        themeWallpaperEnabled = prefs.getBoolean("theme_wallpaper", false),
        darkWallpaperPath = prefs.getString("dark_wp", "/sdcard/Pictures/Wallpapers/escuro.jpg").orEmpty(),
        lightWallpaperPath = prefs.getString("light_wp", "/sdcard/Pictures/Wallpapers/claro.jpg").orEmpty()
    )

    fun setAirplaneOnScreenOff(v: Boolean) = prefs.edit().putBoolean("airplane_screen_off", v).apply()
    fun setPowerSaveOnScreenOff(v: Boolean) = prefs.edit().putBoolean("powersave_screen_off", v).apply()
    fun setAutoAnimationsInApp(v: Boolean) = prefs.edit().putBoolean("auto_anim_in_app", v).apply()
    fun setThemeWallpaperEnabled(v: Boolean) = prefs.edit().putBoolean("theme_wallpaper", v).apply()

    var appliedAirplaneByUs: Boolean
        get() = prefs.getBoolean("applied_airplane_by_us", false)
        set(v) = prefs.edit().putBoolean("applied_airplane_by_us", v).apply()

    var appliedPowerSaveByUs: Boolean
        get() = prefs.getBoolean("applied_powersave_by_us", false)
        set(v) = prefs.edit().putBoolean("applied_powersave_by_us", v).apply()

    var selectedAnimWidgetType: String
        get() = prefs.getString("anim_widget_type", "animator").orEmpty().ifBlank { "animator" }
        set(v) = prefs.edit().putString("anim_widget_type", v).apply()
}
