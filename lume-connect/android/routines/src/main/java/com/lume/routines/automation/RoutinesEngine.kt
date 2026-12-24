package com.lume.routines.automation

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.PowerManager
import androidx.core.content.ContextCompat
import com.lume.routines.RoutinesRuntime
import com.lume.routines.migration.HandoverState
import com.lume.routines.widget.WidgetUpdater
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.transformLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Runs the routines while the app's foreground service lives. Holds still while the old app
 * still owns them ([HandoverState.WAITING]).
 */
class RoutinesEngine(private val context: Context, private val runtime: RoutinesRuntime) {
    private val store get() = runtime.store
    private val controller get() = runtime.controller

    private val moment get() = runtime.moment
    private val screenOn get() = moment.screenOn
    private val night = MutableStateFlow(false)
    private var scope: CoroutineScope? = null

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                Intent.ACTION_SCREEN_OFF -> screenOn.value = false
                Intent.ACTION_SCREEN_ON -> screenOn.value = true
            }
        }
    }

    @Synchronized
    fun start() {
        if (scope != null) return
        val s = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        scope = s
        ContextCompat.registerReceiver(
            context, screenReceiver,
            IntentFilter(Intent.ACTION_SCREEN_OFF).apply { addAction(Intent.ACTION_SCREEN_ON) },
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        screenOn.value = context.getSystemService(PowerManager::class.java).isInteractive
        night.value = context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK ==
            Configuration.UI_MODE_NIGHT_YES
        runtime.handover.start(s)

        val ours = runtime.handover.state.map { it != HandoverState.WAITING }.distinctUntilChanged()
        // Before the screen's: it goes off knowing who uses the device.
        moment.held.value = runtime.holders.value
        s.launch { lingering(runtime.holders, HELD_AFTER_MS, ::awake).collect { moment.held.value = it } }
        s.launch { runScreen(ours, screenOn, { controller.onScreenOff { moment.held.value.isNotEmpty() } }, controller::onScreenOn) }
        s.launch { runHeld(ours, screenOn, moment.held, controller::airplane) }
        s.launch { screenOn.collect { if (it) moment.shell.value = controller.isReady() } }
        s.launch { runAutoAnimations(ours) }
        s.launch { runWallpaper(ours) }
        s.launch { ours.collect { if (it) WidgetUpdater.refreshAll(context) } }
        s.launch { runtime.board.changes(runtime.handover.state).collect { WidgetUpdater.routinesChanged(context) } }
    }

    @Synchronized
    fun stop() {
        val s = scope ?: return
        runtime.handover.stop()
        runCatching { context.unregisterReceiver(screenReceiver) }
        s.cancel()
        scope = null
    }

    /** The system went dark or light. */
    fun onNightMode(isDark: Boolean) {
        night.value = isDark
    }

    /**
     * Waits [ms] with the processor kept awake: asleep, the time would stand still. It stays so
     * for a little after, for what comes next to be done, and ends by itself whatever happens.
     */
    private suspend fun awake(ms: Long) {
        val lock = context.getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "lume:routines")
        lock.acquire(ms + 10_000)
        try {
            delay(ms)
        } catch (e: CancellationException) {
            if (lock.isHeld) lock.release()
            throw e
        }
    }

    /**
     * "Faster in apps": the animator scale at 0.3 inside an app and 0 on the launcher, only with
     * the screen on. Turned off, the scale from before comes back.
     */
    private suspend fun runAutoAnimations(ours: Flow<Boolean>) {
        val on = store.state.map { it.autoAnimationsInApp }.distinctUntilChanged()
        combine(ours, on, screenOn) { o, a, s -> Triple(o, a, s) }.collectLatest { (ours, on, screen) ->
            if (!on) moment.faster.value = false
            if (!ours || !screen) return@collectLatest
            if (!on) {
                while (true) {
                    val before = store.animatorBeforeAuto ?: return@collectLatest
                    if (controller.setAnimatorScale(before)) store.animatorBeforeAuto = null else delay(5_000)
                }
            }
            var inApp: Boolean? = null
            while (true) {
                if (store.animatorBeforeAuto == null) {
                    val now = controller.readAnimScales()?.animator
                    if (now == null) {
                        delay(5_000)
                        continue
                    }
                    store.animatorBeforeAuto = now
                }
                val front = controller.appInFront()
                if (front != null) {
                    val here = front !in launchers()
                    if (here != inApp && controller.setAnimatorScale(if (here) 0.3f else 0f)) {
                        inApp = here
                        moment.faster.value = here
                    }
                }
                delay(1_500)
            }
        }
    }

    private fun launchers(): Set<String> {
        val home = context.packageManager.resolveActivity(
            Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME), PackageManager.MATCH_DEFAULT_ONLY,
        )?.activityInfo?.packageName
        return setOfNotNull(home, "com.sec.android.app.launcher")
    }

    /**
     * The theme's wallpaper: when the theme changes, also while the app was not running, and when
     * the routine is turned on. Not on the first run after taking the routines over: the old app
     * put it up already.
     */
    private suspend fun runWallpaper(ours: Flow<Boolean>) {
        val on = store.state.map { it.themeWallpaperEnabled }.distinctUntilChanged()
        var wasOff = false
        combine(ours, on, night) { o, w, n -> Triple(o, w, n) }.collectLatest { (ours, on, dark) ->
            if (!ours) return@collectLatest
            if (!on) {
                wasOff = true
                return@collectLatest
            }
            val up = store.wallpaperIsDark
            when {
                wasOff || (up != null && up != dark) -> if (controller.applyThemeWallpaper(dark)) wasOff = false
                up == null -> store.wallpaperIsDark = dark
            }
        }
    }

    internal companion object {
        /** A minute after what used the device ended: it may be back at once. */
        const val HELD_AFTER_MS = 60_000L

        /** [holders], and the last of them for [after] more, waited by [pause]. */
        @OptIn(ExperimentalCoroutinesApi::class)
        fun lingering(holders: Flow<Set<Holder>>, after: Long, pause: suspend (Long) -> Unit = { delay(it) }): Flow<Set<Holder>> {
            var had = false
            return holders.distinctUntilChanged().transformLatest { now ->
                if (now.isEmpty() && had) pause(after)
                had = now.isNotEmpty()
                emit(now)
            }
        }

        /** Calls [airplane] whenever the screen is off and nobody uses the device: whether one waited is for it to know. */
        suspend fun runHeld(
            ours: Flow<Boolean>,
            screenOn: StateFlow<Boolean>,
            held: StateFlow<Set<Holder>>,
            airplane: suspend (still: () -> Boolean) -> Unit,
        ) {
            combine(ours, screenOn, held) { o, s, h -> o && !s && h.isEmpty() }.distinctUntilChanged().collectLatest {
                if (it) airplane { !screenOn.value && held.value.isEmpty() }
            }
        }

        /**
         * One step at a time, always towards the screen's latest state: off and on again in a
         * blink never leaves the "off" half behind. What could not be undone is tried again
         * while the screen stays on.
         */
        suspend fun runScreen(
            ours: Flow<Boolean>,
            screenOn: StateFlow<Boolean>,
            off: suspend () -> Unit,
            on: suspend () -> Boolean,
        ) {
            val state = MutableStateFlow<Boolean?>(null)
            coroutineScope {
                launch { combine(ours, screenOn) { o, s -> if (o) s else null }.collect { state.value = it } }
                state.collect { screen ->
                    when (screen) {
                        false -> off()
                        true -> {
                            var wait = 2_000L
                            while (!on() && state.value == true) {
                                // the screen going off again cuts the wait short
                                withTimeoutOrNull(wait) { state.first { it != true } }
                                wait = (wait * 2).coerceAtMost(60_000)
                            }
                        }
                        null -> Unit
                    }
                }
            }
        }
    }
}
