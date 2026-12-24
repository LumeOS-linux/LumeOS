package com.lume.connect.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs

class GlideTest {
    private val ms = 1_000_000L
    private var now = 0L
    private val out = mutableListOf<Pair<Long, String>>()
    private val glide = Glide({ now }) { out += now / ms to String(it).trim().substringAfter("\"report\":").removeSuffix("}") }

    /** Plays until [until] ms, bringing what [air] has when its time comes. */
    private fun play(until: Long, air: Map<Long, () -> Unit> = emptyMap()) {
        while (now < until * ms) {
            air[now / ms]?.takeIf { now % ms == 0L }?.invoke()
            glide.play()
            now += ms / 4
        }
    }

    private fun dx(line: String) = line.trim('[', ']').split(',').map { it.toInt() }.let { (it[1] or (it[2] shl 8)).toShort().toInt() }

    @Test
    fun onAGoodNetworkNothingWaits() {
        play(400, (0L..38L).associate { it * 10 to { glide.way(12, 0, 0, 0, 8, 0) } })
        assertEquals((0L..38L).map { it * 10 to "[0,12,0,0,0,0,0]" }, out)
    }

    @Test
    fun aLumpIsPlayedInTheTimeTheHandTook() {
        play(200, mapOf(5L to { glide.way(90, -45, 1, 0, 30, 0) }))
        assertEquals(90, out.sumOf { dx(it.second) })
        assertEquals(5L, out.first().first)
        assertTrue("$out", out.last().first - 5 in 18..30)
        // Each part at about the speed of the hand, 3 a ms.
        out.zipWithNext { a, b -> assertTrue("$out", abs(dx(a.second) - 3 * (b.first - a.first)) <= 7) }
        assertEquals("the wheel at once, and once", listOf(1) + List(out.size - 1) { 0 }, out.map { it.second.split(',')[5].toInt() })
    }

    @Test
    fun farBehindItCatchesUp() {
        play(400, mapOf(0L to { glide.way(1000, 0, 0, 0, 200, 0) }))
        assertEquals(1000, out.sumOf { dx(it.second) })
        assertTrue("$out", out.last().first in 90..170)
    }

    @Test
    fun aPressGoesInItsPlaceAndTheHoldIsKept() {
        glide.way(40, 0, 0, 0, 20, 0)
        glide.step { out += now / ms to "press" }
        glide.step(Glide.holdOf("{}\n{\"id\":1,\"command\":\"delay\",\"duration\":80}\n".toByteArray())) { out += now / ms to "slam" }
        glide.way(5, 0, 0, 0, 4, 1)
        play(200)
        val at = out.indexOfFirst { it.second == "press" }
        assertEquals(40, out.take(at).sumOf { dx(it.second) })
        assertTrue("$out", out[at].first <= 20)
        assertEquals("slam", out[at + 1].second)
        assertEquals(81L, out[at + 2].first - out[at + 1].first)
        assertEquals("[1,5,0,0,0,0,0]", out[at + 2].second)
        assertEquals(at + 3, out.size)
    }
}
