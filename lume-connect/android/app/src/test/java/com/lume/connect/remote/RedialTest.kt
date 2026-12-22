package com.lume.connect.remote

import org.junit.Assert.assertEquals
import org.junit.Test

class RedialTest {
    private val r = Redial()

    @Test
    fun whatLastedIsDialledAgainSoonAndWhatDoesNotWorkEverLater() {
        assertEquals(listOf(1, 2, 5, 15, 60, 300, 300), List(7) { (r.after(false, null) / 1000).toInt() })
        assertEquals(1_000L, r.after(false, 60_000))
        assertEquals(2_000L, r.after(false, null))
        r.reset()
        assertEquals(1_000L, r.after(false, null))
    }

    @Test
    fun aRefusalWaitsLongAndAConnectionClosedAtOnceIsNoSuccess() {
        assertEquals(300_000L, r.after(true, null))
        r.reset()
        assertEquals(listOf(1, 2, 5, 15, 60, 300), List(6) { (r.after(false, 40) / 1000).toInt() })
    }
}
