package com.lume.connect.remote

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.pow
import kotlin.math.roundToInt

/**
 * How much Android accelerates a mouse: the speed its `VelocityTracker` sees (a parabola through at
 * most 20 samples of the last 100 ms, anew after a stop of 40) on the curve of this version. The
 * same as `ballistics.rs` of `lume-universal`, checked against the same numbers.
 *
 * The desktop says how far the pointer is to go; [give] finds the report that makes Android take
 * it that far at the speed it will see here, which the air changed. Both ends reckoning alike,
 * where the times are the same the report is the mouse's own, however this Android accelerates.
 */
internal class Ballistics(android: Int) {
    private class At(val t: Long, val x: Double, val y: Double)

    private val seen = ArrayDeque<At>()
    private var x = 0.0
    private var y = 0.0
    private var owedX = 0.0
    private var owedY = 0.0

    /** `SDK_INT`, and [FLAT]. */
    @Volatile
    var android = android

    /** Android's pointer speed, -7..7; null when it could not be read. */
    @Volatile
    var setting: Int? = null

    /** The report to write at [now] (ns) for this much more of the way. Less than a step waits. */
    fun give(now: Long, wantX: Float, wantY: Float): Pair<Int, Int> {
        owedX += wantX
        owedY += wantY
        val far = hypot(owedX, owedY)
        if (far == 0.0) return 0 to 0
        forget(now)
        val ux = owedX / far
        val uy = owedY / far
        // The longer, the faster and the more it is accelerated: only one is right.
        var low = far / MOST
        var high = far
        repeat(14) {
            val mid = (low + high) / 2
            if (mid * gain(now, mid * ux, mid * uy) < far) low = mid else high = mid
        }
        val dx = (high * ux).roundToInt()
        val dy = (high * uy).roundToInt()
        if (dx == 0 && dy == 0) return 0 to 0
        val g = report(now, dx, dy)
        owedX -= dx * g
        owedY -= dy * g
        return dx to dy
    }

    /** The mouse makes this report; how many times it goes further than a slow one. */
    fun report(now: Long, dx: Int, dy: Int): Double {
        forget(now)
        val g = gain(now, dx.toDouble(), dy.toDouble())
        x += dx
        y += dy
        seen += At(now, x, y)
        return g
    }

    private fun forget(now: Long) {
        if (seen.isNotEmpty() && now - seen.last().t >= STOPPED_NS) seen.clear()
        while (seen.size >= SAMPLES || seen.isNotEmpty() && now - seen.first().t > HORIZON_NS) seen.removeFirst()
    }

    private fun gain(now: Long, dx: Double, dy: Double): Double {
        val android = android
        if (android and FLAT != 0) return 1.0
        val speed = speed(now, x + dx, y + dy) ?: return 1.0
        if (android < 36) {
            val v = speed * 2.0.pow((setting ?: 0).coerceIn(-7, 7) / 4.0)
            return 1 + ((v - 500) / 2500).coerceIn(0.0, 1.0) * 2
        }
        // Of a mouse of 800 counts an inch. The setting scales all of it.
        val mm = speed / 800 * 25.4
        return when {
            mm <= 32.002 -> return 1.0
            mm <= 52.83 -> 4.79 - 51.254 / mm
            mm <= 119.124 -> 7.28 - 182.737 / mm
            else -> 15.04 - 1107.556 / mm
        } / 3.19
    }

    /** Steps/s at the next report, which gets there at [x0], [y0]; null when Android has none either. */
    private fun speed(now: Long, x0: Double, y0: Double): Double? {
        val n = seen.size + 1.0
        if (seen.isEmpty()) return null
        var s1 = 0.0
        var s2 = 0.0
        var s3 = 0.0
        var s4 = 0.0
        var sx = 0.0
        var sy = 0.0
        var tx = 0.0
        var ty = 0.0
        var t2x = 0.0
        var t2y = 0.0
        for (s in seen) {
            val t = (s.t - now) / 1e9
            val t2 = t * t
            val px = s.x - x0
            val py = s.y - y0
            s1 += t
            s2 += t2
            s3 += t2 * t
            s4 += t2 * t2
            sx += px
            sy += py
            tx += t * px
            ty += t * py
            t2x += t2 * px
            t2y += t2 * py
        }
        val tt = s2 - s1 * s1 / n
        tx -= s1 * sx / n
        ty -= s1 * sy / n
        if (seen.size == 1) return if (tt > 1e-12) hypot(tx / tt, ty / tt) else null
        val tt2 = s3 - s1 * s2 / n
        t2x -= s2 * sx / n
        t2y -= s2 * sy / n
        val t2t2 = s4 - s2 * s2 / n
        val den = tt * t2t2 - tt2 * tt2
        if (abs(den) <= 1e-30) return null
        return hypot((tx * t2t2 - t2x * tt2) / den, (ty * t2t2 - t2y * tt2) / den)
    }

    companion object {
        /** Beside the version, in the same byte: a mouse is not accelerated here (a setting). */
        const val FLAT = 0x80
        private const val STOPPED_NS = 40_000_000L
        private const val HORIZON_NS = 100_000_000L
        private const val SAMPLES = 20
        /** More than any curve gives. */
        private const val MOST = 5.0
    }
}
