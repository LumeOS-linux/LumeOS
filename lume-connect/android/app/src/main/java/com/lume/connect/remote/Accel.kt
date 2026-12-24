package com.lume.connect.remote

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.pow
import kotlin.math.roundToInt

/**
 * What Android does to a mouse (`VelocityControl.cpp`), as `pointer.rs` of `lume-universal` has it:
 * the speed over the last 100 ms, times the scale of the pointer speed setting, gives 1 to 3 times
 * the way. A stop of 40 ms and it begins anew.
 *
 * The desktop says how far the pointer is to go; [give] finds the report that makes Android take
 * it that far, at the speed it will see here, which the air changed. Both ends reckoning alike,
 * where the times are the same the report is the mouse's own, however this Android accelerates.
 */
internal class Accel {
    private class At(val t: Long, val x: Double, val y: Double)

    private val seen = ArrayDeque<At>()
    private var x = 0.0
    private var y = 0.0
    private var owedX = 0f
    private var owedY = 0f

    /** Android's pointer speed setting; null when it could not be read. */
    @Volatile
    var setting: Int? = null

    /** The report, written at [now] (ns), for this much more of the way. What is less than a step waits. */
    fun give(now: Long, wantX: Float, wantY: Float): Pair<Int, Int> {
        owedX += wantX
        owedY += wantY
        val far = hypot(owedX, owedY)
        if (far == 0f) return 0 to 0
        if (seen.isNotEmpty() && now - seen.last().t >= STOPPED_NS) seen.clear()
        while (seen.isNotEmpty() && now - seen.first().t > HORIZON_NS) seen.removeFirst()
        val scale = 2f.pow((setting ?: 0).coerceIn(-7, 7) / 4f)
        val ux = owedX / far
        val uy = owedY / far
        // The longer, the faster and the more it is accelerated: only one is right.
        var low = far / MOST
        var high = far
        repeat(12) {
            val mid = (low + high) / 2
            if (mid * gain(now, mid * ux, mid * uy, scale) < far) low = mid else high = mid
        }
        val dx = (high * ux).roundToInt()
        val dy = (high * uy).roundToInt()
        if (dx == 0 && dy == 0) return 0 to 0
        val g = gain(now, dx.toFloat(), dy.toFloat(), scale)
        owedX -= dx * g
        owedY -= dy * g
        x += dx
        y += dy
        seen += At(now, x, y)
        return dx to dy
    }

    /** How many times its way Android gives this report, as the next one. */
    private fun gain(now: Long, dx: Float, dy: Float, scale: Float): Float {
        val n = seen.size + 1
        if (n < 2) return 1f
        var mt = 0.0
        var mx = 0.0
        var my = 0.0
        val nx = x + dx
        val ny = y + dy
        for (s in seen) {
            mt += (s.t - now) / 1e9
            mx += s.x - nx
            my += s.y - ny
        }
        mt /= n
        mx /= n
        my /= n
        var tt = mt * mt
        var tx = mt * mx
        var ty = mt * my
        for (s in seen) {
            val t = (s.t - now) / 1e9 - mt
            tt += t * t
            tx += t * (s.x - nx - mx)
            ty += t * (s.y - ny - my)
        }
        if (abs(tt) < 1e-12) return MOST
        val speed = (hypot(tx, ty) / tt).toFloat() * scale
        return when {
            speed >= HIGH -> MOST
            speed > LOW -> 1 + (speed - LOW) / (HIGH - LOW) * (MOST - 1)
            else -> 1f
        }
    }

    private companion object {
        const val STOPPED_NS = 40_000_000L
        const val HORIZON_NS = 100_000_000L
        const val LOW = 500f
        const val HIGH = 3000f
        const val MOST = 3f
    }
}
