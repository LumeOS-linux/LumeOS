package com.lume.routines

import com.lume.routines.automation.Holder
import com.lume.routines.automation.Routine
import com.lume.routines.automation.RoutineState
import com.lume.routines.automation.RoutinesBoard
import com.lume.routines.automation.RoutinesEngine
import com.lume.routines.automation.RoutinesMoment
import com.lume.routines.automation.RoutinesStore
import com.lume.routines.automation.Unavailable
import com.lume.routines.migration.HandoverState
import com.lume.routines.widget.WidgetUpdater
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class RoutinesTest {
    private val store = RoutinesStore(FakePrefs()).apply { setAirplaneOnScreenOff(true) }
    private val moment = RoutinesMoment()
    private var handover = HandoverState.DONE
    private val board = RoutinesBoard(store, moment) { handover }

    private fun airplane() = board.now().routines.first { it.routine == Routine.AIRPLANE }

    /** The airplane modes turned on, with the time of each, while [act] happens to the holders and the screen. */
    private fun runs(act: suspend (holders: MutableStateFlow<Set<Holder>>, wait: (Long) -> Unit) -> Unit): List<Long> {
        val at = ArrayList<Long>()
        runTest {
            val holders = MutableStateFlow(setOf(Holder.MIRROR))
            moment.held.value = holders.value
            backgroundScope.launch { RoutinesEngine.lingering(holders, 60_000).collect { moment.held.value = it } }
            backgroundScope.launch {
                RoutinesEngine.runHeld(MutableStateFlow(true), moment.screenOn, moment.held) { still -> if (still()) at += testScheduler.currentTime }
            }
            runCurrent()
            act(holders) { ms -> advanceTimeBy(ms); runCurrent() }
        }
        return at
    }

    @Test fun `it waits for whoever uses the device, and a minute more`() {
        val at = runs { holders, wait ->
            moment.screenOn.value = false
            wait(300_000)
            assertEquals(setOf(Holder.MIRROR), airplane().waiting)
            holders.value = setOf(Holder.UNIVERSAL)
            wait(1_000)
            holders.value = emptySet()
            wait(59_000)
            assertEquals(setOf(Holder.UNIVERSAL), airplane().waiting)
            wait(300_000)
            assertTrue(airplane().waiting.isEmpty())
        }
        assertEquals(listOf(361_000L), at)
    }

    @Test fun `a use that comes back or the screen coming on calls it off`() {
        assertTrue(runs { holders, wait ->
            moment.screenOn.value = false
            wait(1_000)
            holders.value = emptySet()
            wait(30_000)
            holders.value = setOf(Holder.SIDECAR)
            wait(300_000)
            holders.value = emptySet()
            wait(30_000)
            moment.screenOn.value = true
            wait(300_000)
            // Off again, nobody uses it: this one is for the screen going off to turn on.
            moment.screenOn.value = false
            wait(300_000)
        }.isEmpty())
    }

    @Test fun `it waits only when it is on and the screen is off`() {
        moment.held.value = setOf(Holder.MIRROR)
        assertTrue(airplane().waiting.isEmpty())
        moment.screenOn.value = false
        assertEquals(setOf(Holder.MIRROR), airplane().waiting)
        store.appliedAirplaneByUs = true
        assertTrue(airplane().active && airplane().waiting.isEmpty())
        store.appliedAirplaneByUs = false
        store.setAirplaneOnScreenOff(false)
        assertTrue(airplane().waiting.isEmpty())
    }

    @Test fun `without the shell, or with the old app there, none is in force`() {
        store.appliedAirplaneByUs = true
        moment.shell.value = false
        assertEquals(Unavailable.NO_SHIZUKU, board.now().why)
        assertTrue(airplane().enabled && !airplane().active)
        handover = HandoverState.WAITING
        assertEquals(Unavailable.NOT_OURS, board.now().why)
        assertEquals(Unavailable.NOT_OURS, board.set(Routine.POWER_SAVE, true))
        assertFalse(store.state.value.powerSaveOnScreenOff)
    }

    @Test fun `what the widget says`() {
        fun said(s: RoutineState, why: Unavailable? = null) = WidgetUpdater.routineSaid(s, why).text
        val on = RoutineState(Routine.AIRPLANE, true)
        assertEquals("Ligada", said(on))
        assertEquals("Desligada", said(on.copy(enabled = false)))
        assertEquals("Valendo agora", said(on.copy(active = true)))
        assertEquals("Esperando", said(on.copy(waiting = setOf(Holder.MIRROR))))
        assertEquals("Sem resposta", said(on, Unavailable.NO_SHIZUKU))
        assertEquals("Ligada", said(RoutineState(Routine.WALLPAPER, true), Unavailable.NO_SHIZUKU))
        assertEquals("No app antigo", said(on, Unavailable.NOT_OURS))
    }
}
