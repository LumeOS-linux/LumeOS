package com.lume.routines

import android.content.ContextWrapper
import com.lume.routines.automation.RoutinesEngine
import com.lume.routines.automation.SystemController
import com.lume.routines.automation.RoutinesStore
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A phone whose airplane mode and power saving are what the commands made them. */
internal class FakePhone : PrivilegedShell {
    var airplane = "0"
    var power = "0"
    var broken = false
    var slow = 0L
    /** These are done, and their answer is lost. */
    var mute = emptySet<String>()
    /** It reads, and changes nothing. */
    var refuses = false
    var airplaneOn: () -> Unit = {}
    override suspend fun isReady() = !broken
    override suspend fun exec(command: String): Result<String> {
        delay(slow)
        if (broken) return Result.failure(IllegalStateException("EXIT=1"))
        if (refuses && command.startsWith("cmd ")) return Result.failure(IllegalStateException("EXIT=255"))
        val said = Result.success(
            when (command) {
                "settings get global airplane_mode_on" -> airplane
                "settings get global low_power" -> power
                "cmd connectivity airplane-mode enable" -> "".also { airplane = "1"; airplaneOn() }
                "cmd connectivity airplane-mode disable" -> "".also { airplane = "0" }
                "cmd power set-mode 1" -> "".also { power = "1" }
                "cmd power set-mode 0" -> "".also { power = "0" }
                else -> error(command)
            }
        )
        return if (command in mute) Result.failure(IllegalStateException("no answer")) else said
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class ScreenTest {
    private val phone = FakePhone()
    private val store = RoutinesStore(FakePrefs()).apply {
        setAirplaneOnScreenOff(true)
        setPowerSaveOnScreenOff(true)
    }
    private val controller = SystemController(ContextWrapper(null), phone, store)

    @Test fun `off turns them on, on puts them back`() = runTest {
        controller.onScreenOff()
        assertEquals("1" to "1", phone.airplane to phone.power)
        assertTrue(controller.onScreenOn())
        assertEquals("0" to "0", phone.airplane to phone.power)
    }

    @Test fun `what the user had on stays on`() = runTest {
        phone.power = "1"
        controller.onScreenOff()
        controller.onScreenOn()
        assertEquals("0" to "1", phone.airplane to phone.power)
    }

    @Test fun `a read or a command that fails is not taken as done`() = runTest {
        phone.broken = true
        controller.onScreenOff()
        assertFalse(store.appliedAirplaneByUs || store.appliedPowerSaveByUs)
    }

    @Test fun `a command that worked with its answer lost is undone all the same`() = runTest {
        phone.mute = setOf("cmd connectivity airplane-mode enable", "cmd power set-mode 1")
        controller.onScreenOff()
        assertEquals("1" to "1", phone.airplane to phone.power)
        assertTrue(store.appliedAirplaneByUs && store.appliedPowerSaveByUs)
        assertTrue(controller.onScreenOn())
        assertEquals("0" to "0", phone.airplane to phone.power)
    }

    @Test fun `a command that failed and changed nothing leaves nothing owed`() = runTest {
        // Owed, it would end the airplane mode the user turns on later.
        phone.refuses = true
        controller.onScreenOff()
        assertEquals("0" to "0", phone.airplane to phone.power)
        assertFalse(store.appliedAirplaneByUs || store.appliedPowerSaveByUs)
    }

    @Test fun `off and on in a blink ends undone`() = runTest {
        val screen = MutableStateFlow(true)
        phone.slow = 500
        backgroundScope.launch { RoutinesEngine.runScreen(MutableStateFlow(true), screen, controller::onScreenOff, controller::onScreenOn) }
        runCurrent()
        repeat(5) {
            screen.value = false
            advanceTimeBy(700)
            screen.value = true
            advanceTimeBy(50)
        }
        advanceTimeBy(20_000)
        assertEquals("0" to "0", phone.airplane to phone.power)
        assertFalse(store.appliedAirplaneByUs || store.appliedPowerSaveByUs)
    }

    @Test fun `what could not be undone is tried again`() = runTest {
        controller.onScreenOff()
        phone.broken = true
        val screen = MutableStateFlow(true)
        backgroundScope.launch { RoutinesEngine.runScreen(MutableStateFlow(true), screen, controller::onScreenOff, controller::onScreenOn) }
        advanceTimeBy(10_000)
        assertEquals("1", phone.airplane)
        phone.broken = false
        advanceTimeBy(60_000)
        assertEquals("0" to "0", phone.airplane to phone.power)
    }

    @Test fun `the screen going off cuts the wait for another try short`() = runTest {
        controller.onScreenOff()
        phone.broken = true
        val screen = MutableStateFlow(true)
        backgroundScope.launch { RoutinesEngine.runScreen(MutableStateFlow(true), screen, controller::onScreenOff, controller::onScreenOn) }
        advanceTimeBy(200_000) // the waits are a minute long by now
        phone.broken = false
        screen.value = false
        advanceTimeBy(100)
        screen.value = true
        advanceTimeBy(1_000)
        assertEquals("0" to "0", phone.airplane to phone.power)
    }

    @Test fun `nothing runs while the old app owns them, and its debt is paid once they are ours`() = runTest {
        val ours = MutableStateFlow(false)
        val screen = MutableStateFlow(false)
        backgroundScope.launch { RoutinesEngine.runScreen(ours, screen, controller::onScreenOff, controller::onScreenOn) }
        advanceTimeBy(1_000)
        assertEquals("0" to "0", phone.airplane to phone.power)
        screen.value = true
        phone.airplane = "1"
        store.appliedAirplaneByUs = true
        advanceTimeBy(1_000)
        assertEquals("1", phone.airplane)
        ours.value = true
        advanceTimeBy(1_000)
        assertEquals("0", phone.airplane)
    }

    @Test fun `the app in front`() {
        assertEquals("com.sec.android.app.launcher", SystemController.frontPackage("  mResumedActivity: ActivityRecord{1a2b u0 com.sec.android.app.launcher/.activities.LauncherActivity t5}"))
        assertEquals("com.foo", SystemController.frontPackage("topResumedActivity=ActivityRecord{77 u0 com.foo/com.bar.Main t9}"))
        assertNull(SystemController.frontPackage(""))
    }
}
