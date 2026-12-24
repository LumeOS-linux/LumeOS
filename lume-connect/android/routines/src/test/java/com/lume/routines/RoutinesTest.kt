package com.lume.routines

import android.content.ContextWrapper
import com.lume.routines.automation.Holder
import com.lume.routines.automation.Routine
import com.lume.routines.automation.RoutineState
import com.lume.routines.automation.RoutinesBoard
import com.lume.routines.automation.RoutinesEngine
import com.lume.routines.automation.RoutinesMoment
import com.lume.routines.automation.RoutinesStore
import com.lume.routines.automation.SystemController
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

    /** When the airplane mode was turned on, while [act] happens to the holders and the screen, as the engine has it. */
    private fun runs(
        first: Set<Holder> = setOf(Holder.MIRROR),
        act: suspend (holders: MutableStateFlow<Set<Holder>>, wait: (Long) -> Unit) -> Unit,
    ): List<Long> {
        val at = ArrayList<Long>()
        runTest {
            val phone = FakePhone().apply { airplaneOn = { at += testScheduler.currentTime } }
            val controller = SystemController(ContextWrapper(null), phone, store)
            val ours = MutableStateFlow(true)
            val holders = MutableStateFlow(first)
            moment.held.value = holders.value
            backgroundScope.launch { RoutinesEngine.lingering(holders, 60_000).collect { moment.held.value = it } }
            backgroundScope.launch {
                RoutinesEngine.runScreen(ours, moment.screenOn, { controller.onScreenOff { moment.held.value.isNotEmpty() } }, controller::onScreenOn)
            }
            backgroundScope.launch { RoutinesEngine.runHeld(ours, moment.screenOn, moment.held, controller::airplane) }
            runCurrent()
            act(holders) { ms -> advanceTimeBy(ms); runCurrent() }
            assertEquals(phone.airplane == "1", store.appliedAirplaneByUs)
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
            assertTrue(airplane().waiting.isEmpty() && airplane().active)
        }
        assertEquals(listOf(361_000L), at)
    }

    @Test fun `with nobody there it goes on at once, and once`() {
        assertEquals(listOf(0L), runs(emptySet()) { holders, wait ->
            moment.screenOn.value = false
            wait(1_000)
            // Somebody comes and goes with it on already.
            holders.value = setOf(Holder.MIRROR)
            wait(1_000)
            holders.value = emptySet()
            wait(300_000)
        })
    }

    @Test fun `the use that ends as the screen goes off does not lose it the night`() {
        for (screenFirst in listOf(true, false)) for (late in listOf(-1L, 0L, 1L)) {
            moment.screenOn.value = true
            store.appliedAirplaneByUs = false
            val at = runs { holders, wait ->
                holders.value = emptySet()
                wait(59_999)
                val off = { moment.screenOn.value = false }
                if (late < 0) off()
                if (late == 0L && screenFirst) off()
                wait(1)
                if (late == 0L && !screenFirst) off()
                wait(1)
                if (late > 0) off()
                wait(10_000)
            }
            assertEquals("$late $screenFirst", 1, at.size)
        }
    }

    @Test fun `whichever of the two comes first, it is turned on once`() = runTest {
        for (heldFirst in listOf(true, false)) {
            var times = 0
            val phone = FakePhone().apply { airplaneOn = { times++ } }
            val controller = SystemController(ContextWrapper(null), phone, store)
            // The end of the use, seen before the screen's step or after it.
            var held = true
            if (heldFirst) {
                held = false
                controller.airplane { true }
                assertEquals(0, times)
            }
            controller.onScreenOff { held }
            held = false
            controller.airplane { true }
            controller.airplane { true }
            assertEquals(1, times)
            assertTrue(controller.onScreenOn())
            // The screen on calls off what waited.
            controller.onScreenOff { true }
            controller.onScreenOn()
            controller.airplane { true }
            assertEquals(1, times)
        }
    }

    @Test fun `the minute is waited as it is told to, and only after a use`() = runTest {
        val waits = ArrayList<Long>()
        val holders = MutableStateFlow(emptySet<Holder>())
        val seen = ArrayList<Set<Holder>>()
        backgroundScope.launch { RoutinesEngine.lingering(holders, 60_000) { waits += it }.collect { seen += it } }
        runCurrent()
        assertTrue(waits.isEmpty())
        holders.value = setOf(Holder.MIRROR)
        runCurrent()
        holders.value = emptySet()
        runCurrent()
        assertEquals(listOf(60_000L), waits)
        assertEquals(listOf(emptySet(), setOf(Holder.MIRROR), emptySet()), seen)
    }

    @Test fun `a use that comes back or the screen coming on calls it off`() {
        assertEquals(listOf(661_000L), runs { holders, wait ->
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
            // Off again and nobody uses it: at once.
            moment.screenOn.value = false
            wait(300_000)
        })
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
