package com.lume.connect.sidecar

import android.os.Process
import android.util.Log
import android.view.Surface
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean

data class SidecarStats(
    val connected: Boolean = false,
    val statusText: String = "Conectando...",
    val hostUsed: String = "",
    val transportLabel: String = "",
    val codec: String = "",
    val videoWidth: Int = 0,
    val videoHeight: Int = 0,
    val targetFps: Int = 60,
    val fps: Float = 0f,
    val decodeMs: Float = 0f,
    val bitrateMbps: Float = 0f,
    val rttMs: Float = 0f,
    val error: String? = null
)

data class SidecarConnectParams(
    val hostIps: List<String>,
    val port: Int,
    val token: String,
    val deviceId: String,
    val deviceName: String,
    val width: Int,
    val height: Int,
    val fps: Int,
    val dpi: Int,
    val bitrateKbps: Int,
    val mode: String = "extend",
    val placement: String = "right",
    val preferredCodecs: List<String> = listOf("hevc", "h264")
)

/**
 * Manages the TCP (`TCP_NODELAY`) Sidecar connection, video decoding, and
 * non-blocking outbound input queue so touch/stylus events never stall the UI thread.
 */
class SidecarClient(
    private val params: SidecarConnectParams
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _stats = MutableStateFlow(SidecarStats())
    val stats: StateFlow<SidecarStats> = _stats.asStateFlow()

    private val sendQueue = LinkedBlockingQueue<Pair<Byte, ByteArray>>(256)
    private val closed = AtomicBoolean(false)

    @Volatile
    private var socket: Socket? = null

    @Volatile
    private var inputSocket: Socket? = null

    @Volatile
    private var decoder: SidecarDecoder? = null

    @Volatile
    private var surface: Surface? = null

    fun attachSurfaceAndStart(targetSurface: Surface) {
        surface = targetSurface
        scope.launch { runSession() }
    }

    fun setOutputSurface(newSurface: Surface) {
        surface = newSurface
        decoder?.setOutputSurface(newSurface)
    }

    fun sendTouch(points: List<SidecarProtocol.TouchPointPacket>) {
        enqueue(SidecarProtocol.TYPE_TOUCH_FRAME, SidecarProtocol.encodeTouchFrame(points))
    }

    fun sendStylus(packet: SidecarProtocol.StylusPacket) {
        enqueue(SidecarProtocol.TYPE_STYLUS_EVENT, SidecarProtocol.encodeStylusPacket(packet))
    }

    fun sendPointer(kind: Byte, button: Byte, x: Int, y: Int, sx: Int, sy: Int) {
        enqueue(
            SidecarProtocol.TYPE_POINTER_EVENT,
            SidecarProtocol.encodePointerPacket(kind, button, x, y, sx, sy)
        )
    }

    fun sendKey(evdevCode: Int, pressed: Boolean, modifiers: Int = 0) {
        enqueue(
            SidecarProtocol.TYPE_KEY_EVENT,
            SidecarProtocol.encodeKeyPacket(evdevCode, pressed, modifiers)
        )
    }

    fun sendText(text: String) {
        if (text.isNotEmpty()) {
            enqueue(SidecarProtocol.TYPE_TEXT_COMMIT, text.toByteArray(Charsets.UTF_8))
        }
    }

    fun sendGesture(action: String) {
        val raw = JSONObject().put("action", action).toString().toByteArray(Charsets.UTF_8)
        enqueue(SidecarProtocol.TYPE_GESTURE_ACTION, raw)
    }

    fun requestKeyframe() {
        enqueue(SidecarProtocol.TYPE_REQUEST_KEYFRAME, ByteArray(0))
    }

    fun requestResize(width: Int, height: Int, fps: Int? = null) {
        val obj = JSONObject().put("width", width).put("height", height)
        if (fps != null) obj.put("fps", fps)
        enqueue(SidecarProtocol.TYPE_RESIZE_REQUEST, obj.toString().toByteArray(Charsets.UTF_8))
    }

    fun setBitrate(bitrateKbps: Int) {
        val raw = JSONObject().put("bitrate_kbps", bitrateKbps).toString().toByteArray(Charsets.UTF_8)
        enqueue(SidecarProtocol.TYPE_BITRATE_CONTROL, raw)
    }

    private fun enqueue(type: Byte, payload: ByteArray) {
        if (closed.get()) return
        if (!sendQueue.offer(type to payload)) {
            // Drop oldest pointer/move frame rather than blocking the UI thread.
            sendQueue.poll()
            sendQueue.offer(type to payload)
        }
    }

    private suspend fun runSession() {
        val (sock, hostUsed) = connectFirstAvailable() ?: run {
            _stats.value = _stats.value.copy(
                connected = false,
                statusText = "Host indisponível",
                error = "Não foi possível conectar em ${params.hostIps.joinToString()} :${params.port}"
            )
            return
        }
        socket = sock
        val transportLabel = when {
            hostUsed == "127.0.0.1" -> "USB"
            hostUsed.startsWith("100.") -> "Tailscale"
            else -> "LAN"
        }
        _stats.value = _stats.value.copy(
            hostUsed = hostUsed,
            transportLabel = transportLabel,
            statusText = "Autenticando ($transportLabel)..."
        )

        try {
            // Boost reader priority to match audio/video realtime scheduling on Android.
            runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
            val input = DataInputStream(sock.getInputStream())
            val output = DataOutputStream(BufferedOutputStream(sock.getOutputStream(), 16 * 1024))

            SidecarProtocol.writePreamble(output)
            val helloBytes = SidecarProtocol.buildClientHelloJson(
                token = params.token,
                deviceId = params.deviceId,
                deviceName = params.deviceName,
                width = params.width,
                height = params.height,
                fps = params.fps,
                dpi = params.dpi,
                bitrateKbps = params.bitrateKbps,
                mode = params.mode,
                placement = params.placement,
                preferredCodecs = params.preferredCodecs
            )
            SidecarProtocol.writeFrame(output, SidecarProtocol.TYPE_CLIENT_HELLO, 0, helloBytes)
            output.flush()

            SidecarProtocol.readPreamble(input)
            val respFrame = SidecarProtocol.readFrame(input)
            if (respFrame.type != SidecarProtocol.TYPE_SERVER_HELLO) {
                throw IllegalStateException("Expected ServerHello, got ${respFrame.type}")
            }
            val serverHello = SidecarProtocol.parseServerHello(respFrame.payload)
            if (!serverHello.ok) {
                throw IllegalStateException(serverHello.error ?: "Host recusou a sessão")
            }

            val targetSurface = surface ?: throw IllegalStateException("Surface indisponível")
            val dec = SidecarDecoder(
                codecName = serverHello.codec,
                width = serverHello.width,
                height = serverHello.height,
                fps = serverHello.fps,
                surface = targetSurface,
                onStats = { fps, decMs, mbps ->
                    _stats.value = _stats.value.copy(
                        fps = fps,
                        decodeMs = decMs,
                        bitrateMbps = mbps
                    )
                },
                onNeedKeyframe = { requestKeyframe() }
            )
            dec.start()
            decoder = dec

            _stats.value = _stats.value.copy(
                connected = true,
                statusText = "Conectado",
                codec = serverHello.codec.uppercase(),
                videoWidth = serverHello.width,
                videoHeight = serverHello.height,
                targetFps = serverHello.fps,
                error = null
            )

            // Open a dedicated secondary TCP socket for Input + Control + Ping so the primary
            // Video socket stays 100% unidirectional (zero adbd Nagle turnaround while touching/drawing!).
            val inputChannelJob = if (serverHello.sessionId.isNotBlank()) {
                scope.launch {
                    runDedicatedInputChannel(hostUsed, serverHello.sessionId)
                }
            } else {
                // Legacy single-socket fallback
                scope.launch {
                    while (isActive && !closed.get()) {
                        val item = sendQueue.take()
                        SidecarProtocol.writeFrame(output, item.first, 0, item.second)
                        var drained = 0
                        while (drained < 16) {
                            val next = sendQueue.poll() ?: break
                            SidecarProtocol.writeFrame(output, next.first, 0, next.second)
                            drained++
                        }
                        output.flush()
                    }
                }
            }

            // Inbound reader loop on a dedicated URGENT_DISPLAY OS thread (never migrates across
            // coroutine pool threads, 100% unidirectional video, zero-GC reusable frame buffer).
            val readerErr = java.util.concurrent.atomic.AtomicReference<Exception?>(null)
            val videoThread = Thread({
                runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
                val frameReader = SidecarProtocol.ReusableFrameReader()
                try {
                    while (!closed.get()) {
                        frameReader.readNext(input)
                        val fLen = frameReader.length
                        val fBuf = frameReader.buffer
                        when (frameReader.type) {
                            SidecarProtocol.TYPE_VIDEO_AU -> {
                                if (fLen > 12) {
                                    val ptsUs =
                                        ((fBuf[0].toLong() and 0xff) shl 56) or
                                            ((fBuf[1].toLong() and 0xff) shl 48) or
                                            ((fBuf[2].toLong() and 0xff) shl 40) or
                                            ((fBuf[3].toLong() and 0xff) shl 32) or
                                            ((fBuf[4].toLong() and 0xff) shl 24) or
                                            ((fBuf[5].toLong() and 0xff) shl 16) or
                                            ((fBuf[6].toLong() and 0xff) shl 8) or
                                            (fBuf[7].toLong() and 0xff)
                                    val isKey = (frameReader.flags and SidecarProtocol.FLAG_VIDEO_KEYFRAME) != 0
                                    dec.submitAccessUnit(fBuf, 12, fLen - 12, ptsUs, isKey)
                                }
                            }
                            SidecarProtocol.TYPE_PONG -> {
                                if (fLen >= 8) {
                                    val sentUs = ByteBuffer.wrap(fBuf, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                                    val nowUs = System.nanoTime() / 1_000L
                                    val rtt = ((nowUs - sentUs) / 1000f).coerceIn(0f, 999f)
                                    Log.i(TAG, String.format("rtt=%.2fms", rtt))
                                    _stats.value = _stats.value.copy(rttMs = rtt)
                                }
                            }
                        }
                    }
                } catch (e: Exception) {
                    readerErr.set(e)
                }
            }, "sidecar-video-rx").apply {
                priority = Thread.MAX_PRIORITY
                isDaemon = true
                start()
            }
            videoThread.join()
            readerErr.get()?.let { throw it }

            inputChannelJob.cancel()
        } catch (e: Exception) {
            if (!closed.get()) {
                Log.w(TAG, "Sidecar session ended: ${e.message}")
                _stats.value = _stats.value.copy(
                    connected = false,
                    statusText = "Desconectado",
                    error = e.message
                )
            }
        } finally {
            close()
        }
    }

    private fun connectFirstAvailable(): Pair<Socket, String>? {
        val candidates = params.hostIps.distinct().filter { it.isNotBlank() }
        for (host in candidates) {
            if (closed.get()) return null
            _stats.value = _stats.value.copy(statusText = "Tentando $host:${params.port}...")
            try {
                val s = Socket()
                s.tcpNoDelay = true
                s.receiveBufferSize = 1024 * 1024
                runCatching { s.trafficClass = 0x10 } // IPTOS_LOWDELAY
                val timeoutMs = if (host == "127.0.0.1") 600 else 2500
                s.connect(InetSocketAddress(host, params.port), timeoutMs)
                return s to host
            } catch (e: Exception) {
                Log.d(TAG, "Candidate $host:${params.port} unreachable: ${e.message}")
            }
        }
        return null
    }

    private suspend fun runDedicatedInputChannel(host: String, sessionId: String) {
        try {
            runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
            val s = Socket()
            s.tcpNoDelay = true
            s.sendBufferSize = 64 * 1024
            s.receiveBufferSize = 64 * 1024
            runCatching { s.trafficClass = 0x10 }
            s.connect(InetSocketAddress(host, params.port), 2000)
            inputSocket = s

            val inp = DataInputStream(s.getInputStream())
            val rawOut = s.getOutputStream()
            val out = DataOutputStream(rawOut)

            SidecarProtocol.writePreamble(out)
            val helloBytes = SidecarProtocol.buildClientHelloJson(
                token = params.token,
                deviceId = params.deviceId,
                deviceName = params.deviceName,
                width = 0,
                height = 0,
                fps = 0,
                dpi = 0,
                bitrateKbps = 0,
                mode = params.mode,
                placement = params.placement,
                channel = "input",
                sessionId = sessionId
            )
            SidecarProtocol.writeFrame(out, SidecarProtocol.TYPE_CLIENT_HELLO, 0, helloBytes)
            out.flush()

            SidecarProtocol.readPreamble(inp)
            val reply = SidecarProtocol.readFrame(inp)
            val sh = SidecarProtocol.parseServerHello(reply.payload)
            if (!sh.ok) {
                Log.w(TAG, "Input channel rejected: ${sh.error}")
                return
            }
            Log.i(TAG, "Dedicated Input/Control TCP channel attached ($host:${params.port})")

            // Dedicated URGENT_DISPLAY Pong reader thread (zero Dispatchers.IO wakeup jitter).
            val pongThread = Thread({
                runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
                try {
                    while (!closed.get()) {
                        val f = SidecarProtocol.readFrame(inp)
                        if (f.type == SidecarProtocol.TYPE_PONG && f.payload.size >= 8) {
                            val sentUs = ByteBuffer.wrap(f.payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                            val nowUs = System.nanoTime() / 1_000L
                            val rtt = ((nowUs - sentUs) / 1000f).coerceIn(0f, 999f)
                            Log.i(TAG, String.format("input_rtt=%.2fms", rtt))
                            _stats.value = _stats.value.copy(rttMs = rtt)
                        }
                    }
                } catch (_: Exception) {}
            }, "sidecar-pong").apply {
                priority = Thread.MAX_PRIORITY
                isDaemon = true
                start()
            }

            // Live 2-second RTT probe safely isolated on the Input socket.
            val pingJob = scope.launch {
                delay(300)
                while (isActive && !closed.get()) {
                    enqueue(SidecarProtocol.TYPE_PING, SidecarProtocol.encodePing(System.nanoTime() / 1_000L))
                    delay(2_000)
                }
            }

            // Coalesce queued packets into a single unbuffered socket.write() syscall.
            val batchBuf = java.io.ByteArrayOutputStream(512)
            val batchDos = DataOutputStream(batchBuf)
            while (!closed.get()) {
                val item = sendQueue.take()
                batchBuf.reset()
                SidecarProtocol.writeFrame(batchDos, item.first, 0, item.second)
                var drained = 0
                while (drained < 16) {
                    val next = sendQueue.poll() ?: break
                    SidecarProtocol.writeFrame(batchDos, next.first, 0, next.second)
                    drained++
                }
                rawOut.write(batchBuf.toByteArray())
            }
            pingJob.cancel()
            pongThread.interrupt()
        } catch (e: Exception) {
            if (!closed.get()) {
                Log.w(TAG, "Input channel ended: ${e.message}")
            }
        }
    }

    fun close() {
        if (!closed.compareAndSet(false, true)) return
        decoder?.stop()
        decoder = null
        runCatching { inputSocket?.close() }
        inputSocket = null
        runCatching { socket?.close() }
        socket = null
        scope.cancel()
    }

    companion object {
        private const val TAG = "SidecarClient"
    }
}
