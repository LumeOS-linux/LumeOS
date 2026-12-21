package com.lume.connect.sidecar

/**
 * The stream size the user picks on the tablet (F25g): the native panel, 1920 on the long edge
 * or 1280. The PC keeps the desktop area of 1280x800 at any of them (its scale follows the size:
 * 2, 1.5, 1), so a bigger stream is only sharper. Measured on the gr08 GPU (AMD Barcelo), H.265
 * holds 60 fps at 1920x1200 but not at the native 2560x1600, hence the default.
 */
object SidecarResolution {
    /** Long edges offered, in order; 0 is the native panel. */
    val choices = listOf(0, 1920, 1280)

    const val NATIVE = 0
    const val DEFAULT_LONG_EDGE = 1920

    /**
     * The stream size for [longEdge] on a panel of [physLong] x [physShort], landscape, 16-aligned
     * for the hardware codecs. A long edge above the panel's is the panel's.
     */
    fun size(physLong: Int, physShort: Int, longEdge: Int): Pair<Int, Int> {
        val pl = physLong.coerceAtLeast(640)
        val ps = physShort.coerceAtLeast(480)
        val target = if (longEdge <= 0) pl else longEdge.coerceAtMost(pl)
        val scale = target.toFloat() / pl.toFloat()
        val w = (((pl * scale).toInt() + 8) and 15.inv()).coerceAtLeast(640)
        val h = (((ps * scale).toInt() + 8) and 15.inv()).coerceAtLeast(480)
        return w to h
    }

    /** The choice after [current] (cycling); an unknown one goes back to the default. */
    fun next(current: Int): Int {
        val i = choices.indexOf(current)
        return if (i < 0) DEFAULT_LONG_EDGE else choices[(i + 1) % choices.size]
    }

    /**
     * The choice a stream of [width] x [height] stands for on a panel whose long edge is
     * [physLong]: the panel's own size is [NATIVE], anything else its long edge (a size from
     * the intent that is not one of [choices] still shows as itself).
     */
    fun longEdgeOf(width: Int, height: Int, physLong: Int): Int {
        val long = maxOf(width, height)
        return if (long <= 0 || long >= physLong - 16) NATIVE else long
    }

    /** What the sidebar shows for [longEdge]: "Nativa" or the long edge. */
    fun label(longEdge: Int): String = if (longEdge <= 0) "Nativa" else "$longEdge"
}
