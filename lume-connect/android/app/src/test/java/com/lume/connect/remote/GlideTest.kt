package com.lume.connect.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.random.Random

class GlideTest {
    private val ms = 1_000_000L
    private var now = 0L
    private val out = mutableListOf<Pair<Long, String>>()
    private val glide = Glide({ now }, Ballistics(34)) { out += now / ms to String(it).trim().substringAfter("\"report\":").removeSuffix("}") }

    /** Plays until [until] ms, bringing what [air] has when its time comes. */
    private fun play(until: Long, air: Map<Long, () -> Unit> = emptyMap()) {
        while (now < until * ms) {
            air[now / ms]?.takeIf { now % ms == 0L }?.invoke()
            glide.play()
            now += ms / 4
        }
    }

    private fun dx(line: String) = line.trim('[', ']').split(',').map { it.toInt() }.let { (it[1] or (it[2] shl 8)).toShort().toInt() }

    /** How far this Android takes the pointer for reports at these times. */
    private fun android(sdk: Int, reports: List<Pair<Long, Int>>): List<Float> {
        val b = Ballistics(sdk)
        return reports.map { (t, d) -> (d * b.report(t * ms, d, 0)).toFloat() }
    }

    @Test
    fun onAGoodNetworkNothingWaitsAndTheMouseIsItself() {
        val hand = (0L until 100L).map { it * 4 to if (it < 50) 3 else 11 }
        // How far Android takes it at the times of the hand, as the desktop says it.
        val way = android(34, hand)
        play(500, hand.indices.associate { hand[it].first to { glide.way(way[it], 0f, 0, 0, 4, 0) } })
        assertEquals(hand.map { it.first }, out.map { it.first })
        hand.zip(out).forEach { (h, o) -> assertTrue("$h $o", abs(h.second - dx(o.second)) <= 1) }
    }

    @Test
    fun howeverItComesThePointerGoesAsFar() {
        for (sdk in listOf(34, 36, 36 or Ballistics.FLAT)) for (seed in 1..20) {
            val r = Random(seed)
            val one = Glide({ now }, Ballistics(sdk)) { out += now / ms to String(it).trim().substringAfter("\"report\":").removeSuffix("}") }
            out.clear()
            now = 0
            val hand = (0L until 200L).map { it * 4 to 2 + (it / 20 % 5).toInt() * 3 }
            val way = android(sdk, hand)
            val whole = way.sum()
            // In lumps of up to 100 ms.
            val air = mutableMapOf<Long, () -> Unit>()
            var i = 0
            while (i < hand.size) {
                val n = r.nextInt(1, 26).coerceAtMost(hand.size - i)
                val d = way.subList(i, i + n).sum()
                air[hand[i + n - 1].first] = { one.way(d, 0f, 0, 0, 4 * n, 0) }
                i += n
            }
            while (now < 1200 * ms) {
                if (now % ms == 0L) air[now / ms]?.invoke()
                one.play()
                now += ms / 4
            }
            val got = android(sdk, out.map { it.first to dx(it.second) }).sum()
            assertTrue("$sdk $seed: $got of $whole", abs(got - whole) <= whole * 0.03f)
            assertTrue("$seed: over at ${out.last().first}", out.last().first <= 800 + 60)
        }
    }

    /** One hiccup of the network must not hold back all that follows. */
    @Test
    fun afterAStallNothingIsHeldBack() {
        val air = (0L until 100L).filter { it !in 20L..30L }.associate { i ->
            i * 4 to { glide.way(3f, 0f, 0, 0, if (i == 31L) 48 else 4, 0) }
        }
        play(600, air)
        val late = out.filter { it.first in 220L..390L }.map { it.first % 4 }
        assertTrue("$out", late.isNotEmpty() && late.all { it == 0L })
    }

    @Test
    fun aLumpIsAShortGlideAndTheWheelGoesOnce() {
        play(200, mapOf(5L to { glide.way(90f, -45f, 1, 0, 40, 0) }))
        assertEquals(5L, out.first().first)
        assertTrue("$out", out.size >= 3 && out.last().first - 5 in 8..36)
        assertEquals("the wheel at once, and once", listOf(1) + List(out.size - 1) { 0 }, out.map { it.second.split(',')[5].toInt() })
    }

    @Test
    fun aPressGoesInItsPlaceAndTheHoldIsKept() {
        glide.way(40f, 0f, 0, 0, 20, 0)
        glide.step { out += now / ms to "press" }
        glide.step(Glide.holdOf("{}\n{\"id\":1,\"command\":\"delay\",\"duration\":80}\n".toByteArray())) { out += now / ms to "slam" }
        glide.way(5f, 0f, 0, 0, 4, 1)
        play(200)
        val at = out.indexOfFirst { it.second == "press" }
        assertTrue("$out", at in 1..5 && out[at].first <= 20)
        assertEquals("slam", out[at + 1].second)
        assertEquals(81L, out[at + 2].first - out[at + 1].first)
        assertEquals("[1,5,0,0,0,0,0]", out[at + 2].second)
        assertEquals(at + 3, out.size)
    }

    @Test
    fun aSlantStaysASlant() {
        play(400, (0L until 60L).associate { it * 4 to { glide.way(6f, -3f, 0, 0, 4, 0) } })
        val x = out.sumOf { dx(it.second) }
        val y = out.sumOf { l -> l.second.trim('[', ']').split(',').map { it.toInt() }.let { (it[3] or (it[4] shl 8)).toShort().toInt() } }
        assertTrue("$x $y", abs(x + 2 * y) <= max(3, hypot(x.toFloat(), y.toFloat()).toInt() / 50))
    }
}
