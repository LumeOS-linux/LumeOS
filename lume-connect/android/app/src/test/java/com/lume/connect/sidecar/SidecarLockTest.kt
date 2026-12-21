package com.lume.connect.sidecar

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** "Prender no Sidecar" (F25f): where keys go, the edges Android lets go of, and the hold to let go. */
class SidecarLockTest {
    private fun toPc(code: Int, locked: Boolean) = SidecarLock.route(code, locked) as? SidecarLock.Route.ToPc

    @Test
    fun locked_super_and_the_system_shortcuts_go_to_the_pc() {
        assertEquals(EvdevKey.KEY_LEFTMETA, toPc(KeyEvent.KEYCODE_META_LEFT, true)?.evdev)
        assertEquals(EvdevKey.KEY_RIGHTMETA, toPc(KeyEvent.KEYCODE_META_RIGHT, true)?.evdev)
        // Alt+Tab, Ctrl+Esc, Alt+F4: each key of them.
        for (k in intArrayOf(KeyEvent.KEYCODE_ALT_LEFT, KeyEvent.KEYCODE_TAB, KeyEvent.KEYCODE_CTRL_LEFT,
                KeyEvent.KEYCODE_ESCAPE, KeyEvent.KEYCODE_F4)) {
            assertTrue("key $k", toPc(k, true) != null)
        }
        // AltGr is its own key (ABNT2 needs it for / ? °).
        assertEquals(EvdevKey.KEY_RIGHTALT, toPc(KeyEvent.KEYCODE_ALT_RIGHT, true)?.evdev)
        assertEquals(EvdevKey.KEY_RIGHTCTRL, toPc(KeyEvent.KEYCODE_CTRL_RIGHT, true)?.evdev)
    }

    @Test
    fun locked_the_rest_of_the_keyboard_never_reaches_android() {
        for (k in intArrayOf(KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_SEARCH, KeyEvent.KEYCODE_ALL_APPS,
                KeyEvent.KEYCODE_APP_SWITCH, KeyEvent.KEYCODE_LANGUAGE_SWITCH, KeyEvent.KEYCODE_NOTIFICATION)) {
            assertEquals("key $k", SidecarLock.Route.Swallow, SidecarLock.route(k, true))
        }
    }

    @Test
    fun locked_volume_media_and_power_stay_with_android() {
        for (k in intArrayOf(KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_VOLUME_DOWN, KeyEvent.KEYCODE_POWER,
                KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, KeyEvent.KEYCODE_MEDIA_STOP, KeyEvent.KEYCODE_MEDIA_FAST_FORWARD,
                KeyEvent.KEYCODE_MEDIA_REWIND, KeyEvent.KEYCODE_HEADSETHOOK, KeyEvent.KEYCODE_MUTE)) {
            assertEquals("key $k", SidecarLock.Route.System, SidecarLock.route(k, true))
        }
    }

    @Test
    fun unlocked_android_keeps_what_has_no_pc_key() {
        assertEquals(SidecarLock.Route.System, SidecarLock.route(KeyEvent.KEYCODE_BACK, false))
        assertEquals(SidecarLock.Route.System, SidecarLock.route(KeyEvent.KEYCODE_SEARCH, false))
        assertEquals(EvdevKey.KEY_A, toPc(KeyEvent.KEYCODE_A, false)?.evdev)
    }

    @Test
    fun the_edges_are_excluded_only_locked_and_only_as_much_as_android_honours() {
        // Tab S7 FE, landscape: 2560x1600 at density 316/160.
        val d = 316f / 160f
        assertTrue(SidecarLock.edgeBands(2560, 1600, d, locked = false).isEmpty())
        val bands = SidecarLock.edgeBands(2560, 1600, d, locked = true)
        assertEquals(2, bands.size)
        val (left, right) = bands
        assertEquals(0, left.left)
        assertEquals(2560, right.right)
        for (b in bands) {
            assertTrue("at most 200 dp tall", b.bottom - b.top <= (200 * d).toInt())
            assertTrue("centred (to the pixel)", kotlin.math.abs((1600 - b.bottom) - b.top) <= 1)
        }
        // A short view: never taller than the view.
        val small = SidecarLock.edgeBands(800, 300, d, locked = true)
        assertTrue(small.all { it.top >= 0 && it.bottom <= 300 })
    }

    @Test
    fun letting_go_takes_a_hold_of_a_second_and_a_half_without_lifting() {
        val h = SidecarLock.Hold()
        h.down(1_000)
        assertFalse(h.letsGo(2_400))
        assertEquals(0.5f, h.progress(1_750), 0.01f)
        assertTrue(h.letsGo(2_500))
        assertFalse("once", h.letsGo(2_600))
        // A tap, or a hold cut short, does nothing.
        h.down(10_000)
        h.up()
        assertFalse(h.letsGo(20_000))
        assertEquals(0f, h.progress(20_000))
    }

    @Test
    fun it_pins_only_where_android_will_not_lock_the_tablet_when_letting_go() {
        // Decision of 21/12 (option c): the app never locks the tablet by itself.
        assertTrue(SidecarLock.mayPin("0"))
        assertFalse("on", SidecarLock.mayPin("1"))
        assertFalse("unset: Android then locks if the lock screen is secure", SidecarLock.mayPin(null))
        assertFalse("anything else", SidecarLock.mayPin(""))
    }

    @Test
    fun letting_go_ends_the_pin_only_if_the_setting_is_off_right_now() {
        // R-F25f 1: read at the moment of letting go, so a change while open never locks the tablet.
        assertEquals(SidecarLock.Unpin.END, SidecarLock.unpin(pinnedNow = true, exitLockedNow = "0"))
        assertEquals("0 then 1 while pinned", SidecarLock.Unpin.LEAVE, SidecarLock.unpin(true, "1"))
        assertEquals("0 then cleared while pinned", SidecarLock.Unpin.LEAVE, SidecarLock.unpin(true, null))
        assertEquals(SidecarLock.Unpin.LEAVE, SidecarLock.unpin(true, ""))
        assertEquals("no pin, whatever the setting", SidecarLock.Unpin.NONE, SidecarLock.unpin(false, "1"))
        assertEquals(SidecarLock.Unpin.NONE, SidecarLock.unpin(false, "0"))
    }

    @Test
    fun a_new_screen_keeps_the_lock_or_adopts_a_pinned_task() {
        // R-F25f 3: recreated, it is as it was; with nothing saved, a pinned task gets the lock button.
        assertTrue("recreated locked", SidecarLock.lockedOnCreate(saved = true, pinnedNow = false))
        assertTrue("recreated locked and pinned", SidecarLock.lockedOnCreate(true, true))
        assertFalse("recreated after letting go, pin left on", SidecarLock.lockedOnCreate(false, true))
        assertTrue("opened over a pinned task", SidecarLock.lockedOnCreate(null, true))
        assertFalse("opened normally", SidecarLock.lockedOnCreate(null, false))
    }
}
