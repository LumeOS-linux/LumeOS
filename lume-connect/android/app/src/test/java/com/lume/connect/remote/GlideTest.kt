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
    private val glide = Glide({ now }, Accel()) { out += now / ms to String(it).trim().substringAfter("\"report\":").removeSuffix("}") }

    /** Plays until [until] ms, bringing what [air] has when its time comes. */
    private fun play(until: Long, air: Map<Long, () -> Unit> = emptyMap()) {
        while (now < until * ms) {
            air[now / ms]?.takeIf { now % ms == 0L }?.invoke()
            glide.play()
            now += ms / 4
        }
    }

    private fun dx(line: String) = line.trim('[', ']').split(',').map { it.toInt() }.let { (it[1] or (it[2] shl 8)).toShort().toInt() }

    /** Android, at its plain pointer speed: how far the pointer goes for reports at these times. */
    private fun android(reports: List<Pair<Long, Int>>): Float {
        val seen = ArrayDeque<Pair<Double, Double>>()
        var raw = 0.0
        var at = 0f
        for ((t, d) in reports) {
            if (seen.isNotEmpty() && t - seen.last().first * 1000 >= 39.999) seen.clear()
            raw += d
            seen += t / 1000.0 to raw
            while (t / 1000.0 - seen.first().first > 0.1) seen.removeFirst()
            val mt = seen.sumOf { it.first } / seen.size
            val mx = seen.sumOf { it.second } / seen.size
            val v = if (seen.size < 2) 0.0 else abs(seen.sumOf { (it.first - mt) * (it.second - mx) } / seen.sumOf { (it.first - mt) * (it.first - mt) })
            at += d * (1 + ((v - 500) / 2500).coerceIn(0.0, 1.0) * 2).toFloat()
        }
        return at
    }

    @Test
    fun onAGoodNetworkNothingWaitsAndTheMouseIsItself() {
        val hand = (0L until 100L).map { it * 4 to if (it < 50) 3 else 11 }
        // How far Android takes it at the times of the hand, as the desktop says it.
        val way = hand.indices.map { android(hand.take(it + 1)) - android(hand.take(it)) }
        play(500, hand.indices.associate { hand[it].first to { glide.way(way[it], 0f, 0, 0, 4, 0) } })
        assertEquals(hand.map { it.first }, out.map { it.first })
        hand.zip(out).forEach { (h, o) -> assertTrue("$h $o", abs(h.second - dx(o.second)) <= 1) }
    }

    @Test
    fun howeverItComesThePointerGoesAsFar() {
        for (seed in 1..20) {
            val r = Random(seed)
            val one = Glide({ now }, Accel()) { out += now / ms to String(it).trim().substringAfter("\"report\":").removeSuffix("}") }
            out.clear()
            now = 0
            val hand = (0L until 200L).map { it * 4 to 2 + (it / 20 % 5).toInt() * 3 }
            val whole = android(hand)
            val way = hand.indices.map { android(hand.take(it + 1)) - android(hand.take(it)) }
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
            val got = android(out.map { it.first to dx(it.second) })
            assertTrue("$seed: $got of $whole", abs(got - whole) <= whole * 0.03f)
            assertTrue("$seed: over at ${out.last().first}", out.last().first <= 800 + 60)
        }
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
