package com.lume.routines

import com.lume.routines.automation.OldRoutines
import com.lume.routines.automation.RoutinesPrefs
import com.lume.routines.automation.RoutinesStore
import com.lume.routines.migration.Handover.Companion.decide
import com.lume.routines.migration.HandoverState.DONE
import com.lume.routines.migration.HandoverState.NOT_NEEDED
import com.lume.routines.migration.HandoverState.WAITING
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HandoverTest {
    private val answer = mapOf<String, Any?>(
        "version" to 1, "airplane_screen_off" to true, "powersave_screen_off" to false,
        "auto_anim_in_app" to true, "theme_wallpaper" to true,
        "dark_wp" to "/sdcard/d.jpg", "light_wp" to "/sdcard/l.jpg", "anim_widget_type" to "window",
        "applied_airplane_by_us" to true, "applied_powersave_by_us" to false,
    )

    @Test fun `every setting comes over, and what the old app still owed`() {
        val prefs = FakePrefs()
        val store = RoutinesStore(prefs)
        assertTrue(store.import(OldRoutines.parse(answer)!!))
        val expected = RoutinesPrefs(true, false, true, true, "/sdcard/d.jpg", "/sdcard/l.jpg", "window")
        assertEquals(expected, store.state.value)
        assertEquals(expected, RoutinesStore(prefs).load())
        assertTrue(store.appliedAirplaneByUs)
        assertFalse(store.appliedPowerSaveByUs)
        assertEquals(1f, store.animatorBeforeAuto)
        assertTrue(store.migrated)
    }

    @Test fun `an answer with a key missing or of another type is no answer`() {
        for (k in answer.keys) {
            assertNull(k, OldRoutines.parse(answer - k))
            assertNull(k, OldRoutines.parse(answer + (k to 3.5)))
        }
    }

    @Test fun `a write that fails marks nothing, and the next one goes through`() {
        val prefs = FakePrefs(refuse = true)
        val store = RoutinesStore(prefs)
        assertFalse(store.import(OldRoutines.parse(answer)!!))
        assertFalse(store.migrated)
        assertTrue(prefs.map.isEmpty())
        prefs.refuse = false
        assertTrue(store.import(OldRoutines.parse(answer)!!))
    }

    @Test fun `a second hand-over does not undo what was changed here`() {
        val store = RoutinesStore(FakePrefs())
        store.import(OldRoutines.parse(answer)!!)
        store.setAirplaneOnScreenOff(false)
        assertTrue(store.import(OldRoutines.parse(answer)!!))
        assertFalse(store.state.value.airplaneOnScreenOff)
    }

    @Test fun `the routines run here only once the old app runs none`() {
        assertEquals(NOT_NEEDED, decide(migrated = false, installed = false, hands = false))
        assertEquals(WAITING, decide(migrated = false, installed = true, hands = false))
        assertEquals(WAITING, decide(migrated = false, installed = true, hands = true))
        assertEquals(DONE, decide(migrated = true, installed = true, hands = true))
        assertEquals(DONE, decide(migrated = true, installed = false, hands = false))
        // someone put the old full version back
        assertEquals(WAITING, decide(migrated = true, installed = true, hands = false))
    }
}
