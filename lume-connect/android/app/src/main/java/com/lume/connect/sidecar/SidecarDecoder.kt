package com.lume.connect.sidecar

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.util.Log
import android.view.Surface
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * Hardware-accelerated ultra-low-latency H.264 / HEVC decoder using Android's
 * **Async `MediaCodec.Callback`** API on a dedicated `URGENT_DISPLAY` HandlerThread.
 *
 * Eliminates `dequeueOutputBuffer` polling jitter, uses `KEY_LOW_LATENCY = 1` +
 * `KEY_OPERATING_RATE = 240` (VPU max clock boost), matches host `tv/bt709` color space,
 * and renders every decoded frame immediately to the target `Surface`.
 */
class SidecarDecoder(
    private val codecName: String,
    private val width: Int,
    private val height: Int,
    private val fps: Int,
    private val surface: Surface,
    private val onStats: (fps: Float, decodeMs: Float, bitrateMbps: Float) -> Unit,
    private val onNeedKeyframe: () -> Unit = {},
    /** The picture size the decoder now puts out (it changes on a live resize). */
    private val onVideoSize: (width: Int, height: Int) -> Unit = { _, _ -> }
) {
    private var codec: MediaCodec? = null
    private var callbackThread: HandlerThread? = null
    private val running = AtomicBoolean(false)

    // Available MediaCodec input buffer indices handed straight from the async callback.
    private val freeInputIndices = ArrayBlockingQueue<Int>(16)
    private val submitTimesByPts = ConcurrentHashMap<Long, Long>(32)

    private val bytesWindow = AtomicLong(0L)
    private val framesWindow = AtomicLong(0L)
    private var lastStatsNs = System.nanoTime()
    private var lastSubmitNs = 0L
    private var maxInGapMs = 0f
    private var lastRenderNs = 0L
    private var maxOutGapMs = 0f
    private var slowOutCount = 0
    private var avgDecodeMs = 0f

    fun start() {
        if (!running.compareAndSet(false, true)) return
        val mime = if (codecName.equals("hevc", ignoreCase = true)) {
            MediaFormat.MIMETYPE_VIDEO_HEVC
        } else {
            MediaFormat.MIMETYPE_VIDEO_AVC
        }
        val format = MediaFormat.createVideoFormat(mime, width, height).apply {
            setInteger(MediaFormat.KEY_FRAME_RATE, fps.coerceIn(24, 120))
            // Match host VA-API `scale_vaapi=format=nv12:out_range=tv:out_color_matrix=bt709`.
            setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
            setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
            setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
            setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            setInteger("vendor.qti-ext-dec-low-latency.enable", 1)
            setInteger("vendor.qti-ext-dec-picture-order.enable", 1)
            setInteger("vendor.rtc-ext-dec-low-latency.enable", 1)
            setInteger("vendor.low-latency.enable", 1)
        }

        val ht = HandlerThread("sidecar-mc-async", Process.THREAD_PRIORITY_URGENT_DISPLAY).apply {
            start()
        }
        callbackThread = ht
        val handler = Handler(ht.looper)

        val mc = createLowLatencyDecoder(mime)
        mc.setCallback(object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) {
                if (running.get()) {
                    freeInputIndices.offer(index)
                }
            }

            override fun onOutputBufferAvailable(
                codec: MediaCodec,
                index: Int,
                info: MediaCodec.BufferInfo
            ) {
                if (!running.get()) return
                val now = System.nanoTime()
                val submitted = submitTimesByPts.remove(info.presentationTimeUs)
                if (submitted != null) {
                    val sampleMs = ((now - submitted) / 1_000_000f).coerceIn(0f, 100f)
                    avgDecodeMs = if (avgDecodeMs == 0f) sampleMs else avgDecodeMs * 0.85f + sampleMs * 0.15f
                }
                // Release immediately with current monotonic render timestamp (zero VSync hold / zero queue).
                try {
                    codec.releaseOutputBuffer(index, now)
                } catch (_: IllegalStateException) {
                    return
                }

                if (lastRenderNs > 0L) {
                    val gapMs = (now - lastRenderNs) / 1_000_000f
                    if (gapMs > maxOutGapMs) maxOutGapMs = gapMs
                    if (gapMs > 25f) slowOutCount++
                }
                lastRenderNs = now
                framesWindow.incrementAndGet()

                val elapsedNs = now - lastStatsNs
                if (elapsedNs >= 1_000_000_000L) {
                    val secs = elapsedNs / 1_000_000_000f
                    val curFps = framesWindow.getAndSet(0) / secs
                    val mbps = (bytesWindow.getAndSet(0) * 8f) / (secs * 1_000_000f)
                    val wInGap = maxInGapMs
                    val wOutGap = maxOutGapMs
                    val wSlow = slowOutCount
                    maxInGapMs = 0f
                    maxOutGapMs = 0f
                    slowOutCount = 0
                    lastStatsNs = now
                    Log.i(
                        TAG,
                        String.format(
                            "stats fps=%.1f decMs=%.2f inGap=%.1f outGap=%.1f slow25=%d mbps=%.2f",
                            curFps,
                            avgDecodeMs,
                            wInGap,
                            wOutGap,
                            wSlow,
                            mbps
                        )
                    )
                    onStats(curFps, avgDecodeMs, mbps)
                }
            }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
                Log.w(TAG, "Async MediaCodec error: ${e.diagnosticInfo}")
                onNeedKeyframe()
            }

            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {
                Log.d(TAG, "Output format: $format")
                val (w, h) = visibleSize(format)
                if (w > 0 && h > 0) onVideoSize(w, h)
            }
        }, handler)

        mc.configure(format, surface, null, 0)
        mc.start()
        codec = mc
        Log.i(TAG, "Started Async MediaCodec (${mc.name} $mime ${width}x${height}@${fps})")
    }

    /** The visible picture size of [format]: the crop rectangle when there is one. */
    private fun visibleSize(format: MediaFormat): Pair<Int, Int> {
        val hasCrop = format.containsKey("crop-left") && format.containsKey("crop-right") &&
            format.containsKey("crop-top") && format.containsKey("crop-bottom")
        if (hasCrop) {
            return (format.getInteger("crop-right") - format.getInteger("crop-left") + 1) to
                (format.getInteger("crop-bottom") - format.getInteger("crop-top") + 1)
        }
        val w = if (format.containsKey(MediaFormat.KEY_WIDTH)) format.getInteger(MediaFormat.KEY_WIDTH) else 0
        val h = if (format.containsKey(MediaFormat.KEY_HEIGHT)) format.getInteger(MediaFormat.KEY_HEIGHT) else 0
        return w to h
    }

    /**
     * Explicitly selects a hardware low-latency decoder (such as Qualcomm's
     * `c2.qti.avc.decoder.low_latency` / `c2.qti.hevc.decoder.low_latency`) over
     * the default buffered video-playback codec returned by `createDecoderByType`.
     */
    private fun createLowLatencyDecoder(mime: String): MediaCodec {
        val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
        var bestLowLatency: String? = null
        var bestFeatureLowLatency: String? = null
        var bestHw: String? = null

        for (info in list.codecInfos) {
            if (info.isEncoder) continue
            val name = info.name
            if (name.contains("secure", ignoreCase = true)) continue
            val supported = info.supportedTypes.any { it.equals(mime, ignoreCase = true) }
            if (!supported) continue

            val isSw = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                info.isSoftwareOnly
            } else {
                name.startsWith("OMX.google.", ignoreCase = true) ||
                    name.startsWith("c2.android.", ignoreCase = true) ||
                    name.contains(".sw.", ignoreCase = true)
            }
            if (isSw) continue

            if (name.contains("low_latency", ignoreCase = true) ||
                name.contains("lowlatency", ignoreCase = true)
            ) {
                bestLowLatency = name
                break
            }
            if (bestFeatureLowLatency == null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val caps = runCatching { info.getCapabilitiesForType(mime) }.getOrNull()
                if (caps?.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency) == true) {
                    bestFeatureLowLatency = name
                }
            }
            if (bestHw == null) {
                bestHw = name
            }
        }

        val chosen = bestLowLatency ?: bestFeatureLowLatency ?: bestHw
        if (chosen != null) {
            return runCatching { MediaCodec.createByCodecName(chosen) }
                .getOrElse { MediaCodec.createDecoderByType(mime) }
        }
        return MediaCodec.createDecoderByType(mime)
    }

    fun submitAccessUnit(nalBytes: ByteArray, offset: Int, length: Int, ptsUs: Long, isKeyframe: Boolean) {
        val mc = codec ?: return
        if (!running.get()) return
        val idx = try {
            freeInputIndices.poll(35, TimeUnit.MILLISECONDS)
        } catch (_: InterruptedException) {
            return
        }
        if (idx == null) {
            onNeedKeyframe()
            return
        }
        try {
            val buf = mc.getInputBuffer(idx) ?: return
            buf.clear()
            buf.put(nalBytes, offset, length)
            val flags = if (isKeyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
            val nowSubmit = System.nanoTime()
            if (lastSubmitNs > 0L) {
                val inGap = (nowSubmit - lastSubmitNs) / 1_000_000f
                if (inGap > maxInGapMs) maxInGapMs = inGap
            }
            lastSubmitNs = nowSubmit
            if (submitTimesByPts.size > 32) submitTimesByPts.clear()
            submitTimesByPts[ptsUs] = nowSubmit
            bytesWindow.addAndGet(length.toLong())
            mc.queueInputBuffer(idx, 0, length, ptsUs, flags)
        } catch (e: IllegalStateException) {
            Log.w(TAG, "Decoder input rejected: ${e.message}")
        }
    }

    fun setOutputSurface(newSurface: Surface) {
        val mc = codec ?: return
        if (!running.get()) return
        runCatching { mc.setOutputSurface(newSurface) }
            .onFailure { Log.w(TAG, "setOutputSurface failed: ${it.message}") }
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        freeInputIndices.clear()
        submitTimesByPts.clear()
        val mc = codec
        codec = null
        if (mc != null) {
            runCatching { mc.stop() }
            runCatching { mc.release() }
        }
        runCatching { callbackThread?.quitSafely() }
        callbackThread = null
    }

    companion object {
        private const val TAG = "SidecarDecoder"
    }
}
