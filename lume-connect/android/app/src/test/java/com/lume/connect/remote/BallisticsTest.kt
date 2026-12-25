package com.lume.connect.remote

import org.junit.Assert.assertEquals
import org.junit.Test

class BallisticsTest {
    private val reports = listOf(
        Triple(0, 3, 0), Triple(4, 6, -2), Triple(8, 9, -3), Triple(31, 40, -8), Triple(32, 12, 0), Triple(40, 9, 1),
        Triple(90, 5, 5), Triple(94, 30, 30), Triple(98, 30, 30),
    )

    private fun gains(sdk: Int, setting: Int): List<Double> {
        val b = Ballistics(sdk).also { it.setting = setting }
        return reports.map { (ms, dx, dy) -> Math.round(b.report(ms * 1_000_000L, dx, dy) * 1000) / 1000.0 }
    }

    /** `ballistics.rs` has the same. */
    @Test
    fun itIsAsTheDesktopReckons() {
        assertEquals(listOf(1.0, 1.865, 2.814, 1.967, 2.416, 2.128, 1.0, 3.0, 3.0), gains(34, 0))
        assertEquals(listOf(1.0, 1.132, 1.531, 1.175, 1.364, 1.243, 1.0, 3.0, 3.0), gains(34, -5))
        assertEquals(listOf(1.0, 1.182, 1.63, 1.226, 1.487, 1.338, 1.0, 3.684, 3.684), gains(36, 0))
        assertEquals(List(9) { 1.0 }, gains(36 or Ballistics.FLAT, 0))
    }
}
