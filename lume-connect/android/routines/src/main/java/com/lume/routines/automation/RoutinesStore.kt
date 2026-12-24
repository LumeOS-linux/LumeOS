package com.lume.routines.automation

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

data class RoutinesPrefs(
    val airplaneOnScreenOff: Boolean = false,
    val powerSaveOnScreenOff: Boolean = false,
    val autoAnimationsInApp: Boolean = false,
    val themeWallpaperEnabled: Boolean = false,
    val darkWallpaperPath: String = DEFAULT_DARK,
    val lightWallpaperPath: String = DEFAULT_LIGHT,
    /** The scale the animations widget and slider change: window, transition, animator or all. */
    val animTarget: String = "animator",
) {
    companion object {
        const val DEFAULT_DARK = "/sdcard/Pictures/Wallpapers/escuro.jpg"
        const val DEFAULT_LIGHT = "/sdcard/Pictures/Wallpapers/claro.jpg"
    }
}

/** The routines' settings, live in [state], and what the engine must undo later. */
class RoutinesStore(private val prefs: SharedPreferences) {
    constructor(context: Context) : this(context.getSharedPreferences("lume_routines_prefs", Context.MODE_PRIVATE))

    private val _state = MutableStateFlow(load())
    val state: StateFlow<RoutinesPrefs> = _state.asStateFlow()

    private val _owed = MutableStateFlow(0)

    /** Another number each time what is owed back changes. */
    val owed: StateFlow<Int> = _owed.asStateFlow()

    fun load(): RoutinesPrefs = RoutinesPrefs(
        airplaneOnScreenOff = prefs.getBoolean(AIRPLANE, false),
        powerSaveOnScreenOff = prefs.getBoolean(POWER_SAVE, false),
        autoAnimationsInApp = prefs.getBoolean(AUTO_ANIM, false),
        themeWallpaperEnabled = prefs.getBoolean(THEME_WALLPAPER, false),
        darkWallpaperPath = prefs.getString(DARK_WP, null) ?: RoutinesPrefs.DEFAULT_DARK,
        lightWallpaperPath = prefs.getString(LIGHT_WP, null) ?: RoutinesPrefs.DEFAULT_LIGHT,
        animTarget = prefs.getString(ANIM_TARGET, null).orEmpty().ifBlank { "animator" },
    )

    private inline fun edit(change: SharedPreferences.Editor.() -> Unit) {
        prefs.edit().apply(change).apply()
        _state.value = load()
    }

    fun setAirplaneOnScreenOff(v: Boolean) = edit { putBoolean(AIRPLANE, v) }
    fun setPowerSaveOnScreenOff(v: Boolean) = edit { putBoolean(POWER_SAVE, v) }
    fun setAutoAnimationsInApp(v: Boolean) = edit { putBoolean(AUTO_ANIM, v) }
    fun setThemeWallpaperEnabled(v: Boolean) = edit { putBoolean(THEME_WALLPAPER, v) }

    var selectedAnimWidgetType: String
        get() = state.value.animTarget
        set(v) = edit { putString(ANIM_TARGET, v) }

    // What the routines changed and owe back. Written through: the process may die with the screen off.

    var appliedAirplaneByUs: Boolean
        get() = prefs.getBoolean(APPLIED_AIRPLANE, false)
        set(v) { prefs.edit().putBoolean(APPLIED_AIRPLANE, v).commit(); _owed.update { it + 1 } }

    var appliedPowerSaveByUs: Boolean
        get() = prefs.getBoolean(APPLIED_POWER_SAVE, false)
        set(v) { prefs.edit().putBoolean(APPLIED_POWER_SAVE, v).commit(); _owed.update { it + 1 } }

    /** The animator scale from before "faster in apps" took it over; null when it has not. */
    var animatorBeforeAuto: Float?
        get() = if (prefs.contains(ANIM_BEFORE)) prefs.getFloat(ANIM_BEFORE, 1f) else null
        set(v) {
            prefs.edit().apply { if (v == null) remove(ANIM_BEFORE) else putFloat(ANIM_BEFORE, v) }.commit()
        }

    /** The theme (dark or not) of the wallpaper last put up; null when never. */
    var wallpaperIsDark: Boolean?
        get() = if (prefs.contains(WALLPAPER_DARK)) prefs.getBoolean(WALLPAPER_DARK, false) else null
        set(v) { prefs.edit().apply { if (v == null) remove(WALLPAPER_DARK) else putBoolean(WALLPAPER_DARK, v) }.commit() }

    /** The old app's routines are here already. */
    val migrated: Boolean get() = prefs.getBoolean(MIGRATED, false)

    /**
     * Takes over the old app's routines: written, read back and only then marked as done. False,
     * with nothing marked, when they did not hold.
     */
    fun import(old: OldRoutines): Boolean {
        if (migrated) return true
        val p = old.prefs
        val written = prefs.edit()
            .putBoolean(AIRPLANE, p.airplaneOnScreenOff)
            .putBoolean(POWER_SAVE, p.powerSaveOnScreenOff)
            .putBoolean(AUTO_ANIM, p.autoAnimationsInApp)
            .putBoolean(THEME_WALLPAPER, p.themeWallpaperEnabled)
            .putString(DARK_WP, p.darkWallpaperPath)
            .putString(LIGHT_WP, p.lightWallpaperPath)
            .putString(ANIM_TARGET, p.animTarget)
            .putBoolean(APPLIED_AIRPLANE, old.appliedAirplane)
            .putBoolean(APPLIED_POWER_SAVE, old.appliedPowerSave)
            .apply {
                // The old app kept no scale to go back to, and the one set now is its own: Android's default.
                if (p.autoAnimationsInApp) putFloat(ANIM_BEFORE, 1f)
            }
            .commit()
        val back = load()
        val held = written && back == p &&
            appliedAirplaneByUs == old.appliedAirplane && appliedPowerSaveByUs == old.appliedPowerSave
        _state.value = back
        return held && prefs.edit().putBoolean(MIGRATED, true).commit()
    }

    companion object {
        const val AIRPLANE = "airplane_screen_off"
        const val POWER_SAVE = "powersave_screen_off"
        const val AUTO_ANIM = "auto_anim_in_app"
        const val THEME_WALLPAPER = "theme_wallpaper"
        const val DARK_WP = "dark_wp"
        const val LIGHT_WP = "light_wp"
        const val ANIM_TARGET = "anim_widget_type"
        const val APPLIED_AIRPLANE = "applied_airplane_by_us"
        const val APPLIED_POWER_SAVE = "applied_powersave_by_us"
        private const val ANIM_BEFORE = "animator_before_auto"
        private const val WALLPAPER_DARK = "wallpaper_is_dark"
        private const val MIGRATED = "migrated_from_widgets"
    }
}

/** What the old app (com.lume.widgets) hands over. */
data class OldRoutines(val prefs: RoutinesPrefs, val appliedAirplane: Boolean, val appliedPowerSave: Boolean) {
    companion object {
        /** Null unless every key is there with its type: a half answer is no answer. */
        fun parse(values: Map<String, Any?>): OldRoutines? {
            if ((values["version"] as? Int ?: 0) < 1) return null
            fun flag(k: String) = values[k] as? Boolean
            fun text(k: String) = (values[k] as? String)?.takeIf { it.isNotBlank() }
            return OldRoutines(
                RoutinesPrefs(
                    airplaneOnScreenOff = flag(RoutinesStore.AIRPLANE) ?: return null,
                    powerSaveOnScreenOff = flag(RoutinesStore.POWER_SAVE) ?: return null,
                    autoAnimationsInApp = flag(RoutinesStore.AUTO_ANIM) ?: return null,
                    themeWallpaperEnabled = flag(RoutinesStore.THEME_WALLPAPER) ?: return null,
                    darkWallpaperPath = text(RoutinesStore.DARK_WP) ?: return null,
                    lightWallpaperPath = text(RoutinesStore.LIGHT_WP) ?: return null,
                    animTarget = text(RoutinesStore.ANIM_TARGET) ?: return null,
                ),
                appliedAirplane = flag(RoutinesStore.APPLIED_AIRPLANE) ?: return null,
                appliedPowerSave = flag(RoutinesStore.APPLIED_POWER_SAVE) ?: return null,
            )
        }
    }
}
