package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Test

class SidecarResolutionTest {
    @Test
    fun the_choices_on_the_tab_s7_fe_panel() {
        // SM-T735: 2560x1600.
        assertEquals(2560 to 1600, SidecarResolution.size(2560, 1600, SidecarResolution.NATIVE))
        assertEquals(1920 to 1200, SidecarResolution.size(2560, 1600, 1920))
        assertEquals(1280 to 800, SidecarResolution.size(2560, 1600, 1280))
    }

    @Test
    fun never_bigger_than_the_panel_and_always_16_aligned() {
        assertEquals(1280 to 800, SidecarResolution.size(1280, 800, 1920))
        val (w, h) = SidecarResolution.size(2340, 1080, 1920)
        assertEquals(0, w % 16)
        assertEquals(0, h % 16)
    }

    @Test
    fun the_button_cycles_native_1920_1280() {
        assertEquals(1920, SidecarResolution.DEFAULT_LONG_EDGE)
        assertEquals(1280, SidecarResolution.next(1920))
        assertEquals(SidecarResolution.NATIVE, SidecarResolution.next(1280))
        assertEquals(1920, SidecarResolution.next(SidecarResolution.NATIVE))
        assertEquals(1920, SidecarResolution.next(1600))
        assertEquals("Nativa", SidecarResolution.label(0))
        assertEquals("1920", SidecarResolution.label(1920))
    }

    @Test
    fun the_label_follows_the_size_the_session_opened_with() {
        // `lume-sidecar-tablet extend nativa` passes --ei width 2560 --ei height 1600.
        assertEquals(SidecarResolution.NATIVE, SidecarResolution.longEdgeOf(2560, 1600, 2560))
        assertEquals("Nativa", SidecarResolution.label(SidecarResolution.longEdgeOf(2560, 1600, 2560)))
        assertEquals(1920, SidecarResolution.longEdgeOf(1920, 1200, 2560))
        assertEquals(1280, SidecarResolution.longEdgeOf(800, 1280, 2560))
        // 16-aligned native size of a 2340x1080 panel is still the native choice.
        assertEquals(SidecarResolution.NATIVE, SidecarResolution.longEdgeOf(2336, 1072, 2340))
        // An odd size from the intent shows as itself; the button then goes to the default.
        assertEquals("1600", SidecarResolution.label(SidecarResolution.longEdgeOf(1600, 1000, 2560)))
        assertEquals(1920, SidecarResolution.next(SidecarResolution.longEdgeOf(1600, 1000, 2560)))
    }
}
