package com.lume.routines.automation

import com.lume.routines.migration.HandoverState
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged

/** The routines there are, by the ids the computer knows them by: these never change. */
enum class Routine(val id: String) {
    AIRPLANE("screen_off_airplane"),
    POWER_SAVE("screen_off_power_save"),
    APPS_FASTER("apps_faster"),
    WALLPAPER("theme_wallpaper"),
    ;

    companion object {
        fun of(id: String): Routine? = entries.firstOrNull { it.id == id }
    }
}

/** What uses this device's network: the airplane mode waits for it to end. */
enum class Holder(val id: String, val label: String) {
    MIRROR("mirror", "Espelho"),
    SIDECAR("sidecar", "Sidecar"),
    UNIVERSAL("universal", "Controle Universal"),
}

data class RoutineState(
    val routine: Routine,
    val enabled: Boolean,
    /** In force now. */
    val active: Boolean = false,
    /** It would be in force, but for these. */
    val waiting: Set<Holder> = emptySet(),
)

/** Why the routines cannot run. */
enum class Unavailable(val id: String) { NO_SHIZUKU("no_shizuku"), NOT_OURS("not_ours") }

data class RoutinesNow(val why: Unavailable?, val routines: List<RoutineState>)

/** What the engine knows of this moment, besides [RoutinesStore]. */
class RoutinesMoment {
    /** Who uses the device, and for a minute after the last one went. */
    val held = MutableStateFlow<Set<Holder>>(emptySet())
    val screenOn = MutableStateFlow(true)
    /** An app is in front, with its effects made faster. */
    val faster = MutableStateFlow(false)
    /** The shell answers; as it was last asked. */
    val shell = MutableStateFlow(true)
}

/** The four routines as they are, for the widget and the computer, and their only switch. */
class RoutinesBoard(
    private val store: RoutinesStore,
    private val moment: RoutinesMoment,
    private val handover: () -> HandoverState,
) {
    fun now(): RoutinesNow {
        val p = store.state.value
        val why = when {
            handover() == HandoverState.WAITING -> Unavailable.NOT_OURS
            !moment.shell.value -> Unavailable.NO_SHIZUKU
            else -> null
        }
        val runs = why == null
        val airplane = p.airplaneOnScreenOff && runs && store.appliedAirplaneByUs
        return RoutinesNow(
            why,
            listOf(
                RoutineState(
                    Routine.AIRPLANE, p.airplaneOnScreenOff, airplane,
                    moment.held.value.takeIf { p.airplaneOnScreenOff && runs && !airplane && !moment.screenOn.value }.orEmpty(),
                ),
                RoutineState(Routine.POWER_SAVE, p.powerSaveOnScreenOff, p.powerSaveOnScreenOff && runs && store.appliedPowerSaveByUs),
                RoutineState(Routine.APPS_FASTER, p.autoAnimationsInApp, p.autoAnimationsInApp && runs && moment.faster.value && moment.screenOn.value),
                RoutineState(Routine.WALLPAPER, p.themeWallpaperEnabled),
            ),
        )
    }

    /** Every change of [now]. [handovers]: the states [handover] goes through. */
    fun changes(handovers: Flow<HandoverState>): Flow<RoutinesNow> = combine(
        listOf(store.state, store.owed, moment.held, moment.screenOn, moment.faster, moment.shell, handovers),
    ) { now() }.distinctUntilChanged()

    /** Null: done. The old app would write over a choice made here while it still runs them. */
    fun set(routine: Routine, on: Boolean): Unavailable? {
        if (handover() == HandoverState.WAITING) return Unavailable.NOT_OURS
        when (routine) {
            Routine.AIRPLANE -> store.setAirplaneOnScreenOff(on)
            Routine.POWER_SAVE -> store.setPowerSaveOnScreenOff(on)
            Routine.APPS_FASTER -> store.setAutoAnimationsInApp(on)
            Routine.WALLPAPER -> store.setThemeWallpaperEnabled(on)
        }
        return null
    }
}
