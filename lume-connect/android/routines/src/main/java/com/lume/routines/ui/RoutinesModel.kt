package com.lume.routines.ui

import com.lume.routines.RoutinesRuntime
import com.lume.routines.automation.AdbWifiState
import com.lume.routines.automation.AnimScales
import com.lume.routines.automation.DisplayState
import com.lume.routines.automation.RoutinesPrefs
import com.lume.routines.migration.HandoverState
import com.lume.routines.widget.WidgetUpdater
import android.content.Context
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** What the system said. Null: not read, or it did not answer. */
data class Readings(
    /** The shell at uid 2000 answers; null until asked. */
    val ready: Boolean? = null,
    val loading: Boolean = true,
    val network5g: Boolean? = null,
    val adb: AdbWifiState? = null,
    val display: DisplayState? = null,
    val scales: AnimScales? = null,
    val busy: Busy? = null,
    /** The last change that did not take. */
    val failed: Busy? = null,
)

enum class Busy { NETWORK, ADB, DISPLAY, ANIMATIONS }

data class RoutinesUi(
    val prefs: RoutinesPrefs = RoutinesPrefs(),
    val handover: HandoverState = HandoverState.NOT_NEEDED,
    val oldAppInstalled: Boolean = false,
    val now: Readings = Readings(),
)

interface RoutinesActions {
    fun airplane(on: Boolean) {}
    fun powerSave(on: Boolean) {}
    fun autoAnimations(on: Boolean) {}
    fun themeWallpaper(on: Boolean) {}
    fun animTarget(target: String) {}
    fun animScale(value: Float) {}
    fun resolution(width: Int) {}
    fun refreshRate(hz: Int) {}
    fun network5g(on: Boolean) {}
    fun adb(on: Boolean) {}
    fun openHealth() {}
}

/** Reads the system and changes it for the routines' screen and the panel. */
class RoutinesModel(
    private val context: Context,
    private val runtime: RoutinesRuntime,
    private val scope: CoroutineScope,
    private val health: () -> Unit,
) : RoutinesActions {
    private val _now = MutableStateFlow(Readings())
    val now: StateFlow<Readings> = _now.asStateFlow()
    private var reading: Job? = null

    private val control get() = runtime.controller
    private val store get() = runtime.store

    fun refresh() {
        if (reading?.isActive == true || _now.value.busy != null) return
        reading = scope.launch {
            val ready = control.isReady()
            if (!ready) {
                _now.value = Readings(ready = false, loading = false)
                return@launch
            }
            _now.update { it.copy(ready = true, loading = it.display == null) }
            val display = control.readDisplay()
            val scales = control.readAnimScales()
            val net = control.is5GAllowed()
            val adb = control.readAdbWifi()
            _now.update {
                if (it.busy != null) it.copy(loading = false)
                else it.copy(loading = false, display = display, scales = scales, network5g = net, adb = adb)
            }
        }
    }

    /** One change at a time; [work] returns what the system says after it, or null. */
    private fun change(what: Busy, work: suspend (Readings) -> Readings?) {
        if (_now.value.busy != null) return
        _now.update { it.copy(busy = what, failed = null) }
        scope.launch {
            val after = runCatching { work(_now.value) }.getOrNull()
            _now.update { (after ?: it.copy(failed = what)).copy(busy = null, loading = false) }
            WidgetUpdater.refreshAll(context)
        }
    }

    private fun saved() = WidgetUpdater.refreshAll(context)

    override fun airplane(on: Boolean) { store.setAirplaneOnScreenOff(on); saved() }
    override fun powerSave(on: Boolean) { store.setPowerSaveOnScreenOff(on); saved() }
    override fun autoAnimations(on: Boolean) { store.setAutoAnimationsInApp(on); saved() }
    override fun themeWallpaper(on: Boolean) = store.setThemeWallpaperEnabled(on)
    override fun animTarget(target: String) { store.selectedAnimWidgetType = target; saved() }

    override fun animScale(value: Float) = change(Busy.ANIMATIONS) { r ->
        control.setAnimTargetScale(store.selectedAnimWidgetType, value)?.let { r.copy(scales = it) }
    }

    override fun resolution(width: Int) = change(Busy.DISPLAY) { r ->
        control.setResolution(width)?.takeIf { it.width == width }?.let { r.copy(display = it) }
    }

    override fun refreshRate(hz: Int) = change(Busy.DISPLAY) { r ->
        control.setRefreshRate(hz)?.takeIf { it.refreshHz == hz }?.let { r.copy(display = it) }
    }

    override fun network5g(on: Boolean) = change(Busy.NETWORK) { r ->
        val now = if (r.network5g == on) on else control.toggle5G()
        now?.takeIf { it == on }?.let { r.copy(network5g = it) }
    }

    override fun adb(on: Boolean) = change(Busy.ADB) { r ->
        val now = if (r.adb?.enabled == on) r.adb else control.toggleAdbWifi()
        now?.takeIf { it.enabled == on }?.let { r.copy(adb = it) }
    }

    override fun openHealth() = health()
}
