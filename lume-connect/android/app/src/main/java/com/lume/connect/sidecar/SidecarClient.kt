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
import com.lume.connect.connection.HomeAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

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
    private val params: SidecarConnectParams,
    /** The way when neither the cable, home nor the tailnet answers; null when there is none. */
    private val relay: SidecarRelay? = null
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

    /** The connection of the session, when it goes over the relay. */
    @Volatile
    private var relayed: SidecarRelay.Way? = null

    /** Only with a relay to go over instead: without one every address is tried every time. */
    private val strangers = SidecarStrangers()

    @Volatile
    private var decoder: SidecarDecoder? = null

    @Volatile
    private var surface: Surface? = null

    /** The size asked for last ([requestResize] changes it live): a new connection asks for it again. */
    @Volatile
    private var wanted = Triple(params.width, params.height, params.fps)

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
        wanted = Triple(width, height, fps ?: wanted.third)
        val obj = JSONObject().put("width", width).put("height", height)
        if (fps != null) obj.put("fps", fps)
        if (relayed != null) {
            val (w, h) = SidecarRelay.size(width, height)
            obj.put("width", w).put("height", h)
        }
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

    /**
     * How one connection ended, and whether making it again can help. [closedAtPreamble]: the host
     * closed before its preamble ([SidecarProtocol.ClosedAtPreamble]).
     */
    private class Ended(
        val reason: String?,
        val retry: Boolean,
        val wasConnected: Boolean,
        val closedAtPreamble: Boolean = false,
        /** The desktop is asking there ([SidecarProtocol.ClosedWhileAsking]). */
        val asking: Boolean = false
    )

    /** The desktop asked the person since this began: it asks across several tries. */
    @Volatile private var asked = false

    /** What to do on the desktop stays on the screen from one try to the next. */
    private fun says(progress: String) = if (asked) ASKING else progress

    /**
     * Connects and keeps the session: when the stream drops (Wi-Fi swapped, the PC slept, a Tailscale
     * route changed) it connects again on its own, with a new handshake and new keys, for up to
     * [RECONNECT_FOR_MS] (only [FIRST_CONNECT_FOR_MS] if it never got in, unless the desktop is
     * asking the person: [ASKED_FOR_MS]). A host that refuses,
     * can't prove the token, speaks another protocol or sends a record that does not open is not
     * tried again ([SidecarProtocol.isFinal]); one that closes before its preamble
     * [CLOSED_AT_PREAMBLE_TIMES] times in a row is an old lume-sidecar, and is not either.
     */
    private suspend fun runSession() {
        var downSince = System.nanoTime()
        var everConnected = false
        var attempt = 0
        var closedAtPreamble = 0
        asked = false
        try {
            while (!closed.get()) {
                val ended = runOnce(attempt)
                if (closed.get()) break
                closedAtPreamble = if (ended.closedAtPreamble) closedAtPreamble + 1 else 0
                if (ended.wasConnected) {
                    everConnected = true
                    asked = false
                    downSince = System.nanoTime()
                    attempt = 0
                }
                asked = asked || ended.asking
                val limitMs = limitMs(everConnected, asked, mayRelay())
                val downMs = (System.nanoTime() - downSince) / 1_000_000
                val final = !ended.retry || closedAtPreamble >= CLOSED_AT_PREAMBLE_TIMES
                if (final || downMs >= limitMs) {
                    _stats.value = _stats.value.copy(
                        connected = false,
                        statusText = if (final) "Desconectado" else "Host indisponível",
                        error = if (ended.asking) ASKED_TOO_LONG else ended.reason
                    )
                    break
                }
                attempt++
                _stats.value = _stats.value.copy(
                    connected = false,
                    statusText = says("Reconectando..."),
                    error = if (ended.asking) null else ended.reason
                )
                delay(RETRY_DELAYS_MS[minOf(attempt - 1, RETRY_DELAYS_MS.size - 1)])
            }
        } finally {
            close()
        }
    }

    /**
     * The hosts to try now, best first: USB, then what the desktop announced last (LAN before
     * Tailscale, [SidecarHosts]) when it is on the same port, then the ones this session started
     * with. The handshake makes any wrong one harmless: it has to prove the token.
     */
    private fun candidates(attempt: Int): List<String> {
        val start = params.hostIps.map { it.trim() }.filter { it.isNotEmpty() }
        val all = if (attempt == 0) {
            start
        } else {
            val announced = SidecarHosts.current()?.takeIf { it.port == params.port }?.hosts.orEmpty()
            val usb = start.filter { it == SidecarTargets.USB_HOST }
            usb + announced + start
        }
        // Cable only, Wi-Fi only or either, as chosen last here or on the desktop (SidecarTransport).
        return SidecarTransport.filter(all.distinct(), SidecarTransport.current().choice)
    }

    /** The address to connect to, checked as resolved: the paired URL may have a name in it. */
    private fun where(host: String): java.net.InetAddress =
        if (host == SidecarTargets.USB_HOST) java.net.InetAddress.getByName(host)
        else HomeAddress.resolve(host, tailnet = true) ?: throw java.io.IOException("not an address of the home network")

    private fun transportOf(host: String) = when {
        host == SidecarRelay.HOST -> SidecarRelay.LABEL
        host == SidecarTargets.USB_HOST -> "USB"
        SidecarHosts.isTailscale(host) -> "Tailscale"
        else -> "LAN"
    }

    /** The person did not ask for the cable alone, and there is a key to go over the relay with. */
    private fun mayRelay(): Boolean =
        relay != null && SidecarTransport.current().choice != SidecarTransport.Choice.USB && relay.hasKey()

    private fun runOnce(attempt: Int): Ended {
        val byRelay = mayRelay()
        val hosts = candidates(attempt).let { if (byRelay) strangers.forTry(it) else it }
        val straight = connectFirstAvailable(hosts, params.port)
        if (straight != null) return session(straight.first, null, straight.second, byRelay)
        if (byRelay && !closed.get()) {
            _stats.value = _stats.value.copy(statusText = says("Chamando o computador pela internet..."))
            val way = try {
                relay!!.meet()
            } catch (e: java.io.IOException) {
                Log.w(TAG, "Not met at the relay: ${e.message}")
                val home = strangers.why()
                return Ended(if (home == null) e.message else "${e.message}. Na rede de casa: $home", retry = true, wasConnected = false)
            }
            return session(null, way, SidecarRelay.HOST, true)
        }
        return Ended(
            if (hosts.isEmpty()) {
                "Nenhum endereço para ${SidecarTransport.current().choice.label}: o desktop ainda não anunciou um"
            } else if (relay != null && SidecarTransport.current().choice != SidecarTransport.Choice.USB) {
                SidecarRelay.NO_KEY
            } else {
                "Não foi possível conectar em ${hosts.joinToString()} :${params.port}"
            },
            retry = true,
            wasConnected = false
        )
    }

    /** One connection, straight ([sock]) or over the relay ([way]), until it ends. */
    private fun session(sock: Socket?, way: SidecarRelay.Way?, hostUsed: String, mayRelay: Boolean): Ended {
        fun hangUp() {
            runCatching { sock?.close() }
            runCatching { way?.close() }
        }
        socket = sock
        relayed = way
        sendQueue.clear()
        val transportLabel = transportOf(hostUsed)
        _stats.value = _stats.value.copy(
            hostUsed = hostUsed,
            transportLabel = transportLabel,
            statusText = says("Autenticando ($transportLabel)...")
        )
        val sessionOver = AtomicBoolean(false)
        val inputEnded = java.util.concurrent.atomic.AtomicReference<Ended?>(null)
        var dec: SidecarDecoder? = null
        var inputChannelJob: kotlinx.coroutines.Job? = null
        var connected = false
        try {
            // Boost reader priority to match audio/video realtime scheduling on Android.
            runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
            val input = DataInputStream(BufferedInputStream(sock?.getInputStream() ?: way!!.input, if (way == null) 256 * 1024 else 16 * 1024))
            val output = DataOutputStream(BufferedOutputStream(sock?.getOutputStream() ?: way!!.output, 16 * 1024))

            val (width, height, fps) = wanted.let { (w, h, fps) ->
                if (way == null) Triple(w, h, fps) else SidecarRelay.size(w, h).let { Triple(it.first, it.second, fps) }
            }
            val hello = SidecarProtocol.buildClientHelloJson(
                deviceId = params.deviceId,
                deviceName = params.deviceName,
                width = width,
                height = height,
                fps = fps,
                dpi = params.dpi,
                bitrateKbps = if (way == null) params.bitrateKbps else SidecarRelay.FIRST_KBPS,
                mode = params.mode,
                placement = params.placement,
                preferredCodecs = params.preferredCodecs,
                transport = SidecarTransport.current()
            )
            // The host proves it knows the token before anything else; the token is never sent, and
            // all that follows is sealed with keys of this connection.
            val secured = if (way != null) SidecarProtocol.handshakeOn(way, input, output, hello)
                else SidecarProtocol.handshakeOn(sock!!, input, output, params.token, hello, "video")
            val serverHello = secured.hello
            // The host keeps the newer choice of cable or Wi-Fi for this device and sends it back.
            val switched = SidecarTransport.adopt(serverHello.transport)
            if (!serverHello.ok) {
                // Refused for coming the other way, under a choice made on the desktop: the next
                // try goes the way it asks.
                return Ended(serverHello.error ?: "Host recusou a sessão", retry = switched, wasConnected = false)
            }

            val targetSurface = surface ?: throw IllegalStateException("Surface indisponível")
            val d = SidecarDecoder(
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
                onNeedKeyframe = { requestKeyframe() },
                // A live resize changes the picture: the HUD and the CAS pass follow it.
                onVideoSize = { w, h ->
                    _stats.value = _stats.value.copy(videoWidth = w, videoHeight = h)
                }
            )
            strangers.forget(hostUsed)
            d.start()
            dec = d
            decoder = d
            connected = true

            _stats.value = _stats.value.copy(
                connected = true,
                statusText = "Conectado",
                codec = serverHello.codec.uppercase(),
                videoWidth = serverHello.width,
                videoHeight = serverHello.height,
                targetFps = serverHello.fps,
                error = null
            )
            Log.i(TAG, "Sidecar connected over $transportLabel ($hostUsed:${params.port}), sealed stream")

            // Open a dedicated secondary TCP socket for Input + Control + Ping so the primary
            // Video socket stays 100% unidirectional (zero adbd Nagle turnaround while touching/drawing!).
            val lastPongNs = java.util.concurrent.atomic.AtomicLong(System.nanoTime())
            inputChannelJob = if (way != null) {
                scope.launch {
                    runOverRelay(secured, output, lastPongNs, sessionOver) { reason, back ->
                        inputEnded.compareAndSet(null, Ended(reason, retry = true, wasConnected = true))
                        if (back) Log.i(TAG, "The desktop answers here again: leaving the relay")
                        hangUp()
                    }
                }
            } else if (serverHello.sessionId.isNotBlank()) {
                scope.launch {
                    runDedicatedInputChannel(hostUsed, serverHello.sessionId, sessionOver) { reason, final, attached ->
                        // No input or no Pong: end this connection too, so a new one is made (or
                        // not, when it can't help). Without the input channel ever attached it does
                        // not count as connected, so a host that keeps refusing it is given up on.
                        inputEnded.compareAndSet(null, Ended(reason, retry = !final, wasConnected = attached))
                        hangUp()
                    }
                }
            } else {
                // Legacy single-socket fallback
                scope.launch {
                    while (isActive && !sessionOver.get()) {
                        val item = sendQueue.poll(200, TimeUnit.MILLISECONDS) ?: continue
                        secured.sealer.write(output, item.first, 0, item.second)
                        var drained = 0
                        while (drained < 16) {
                            val next = sendQueue.poll() ?: break
                            secured.sealer.write(output, next.first, 0, next.second)
                            drained++
                        }
                        output.flush()
                    }
                }
            }

            // Inbound reader loop on a dedicated URGENT_DISPLAY OS thread (never migrates across
            // coroutine pool threads, 100% unidirectional video, zero-GC reusable frame buffer).
            val readerErr = java.util.concurrent.atomic.AtomicReference<Exception?>(null)
            val frameReader = secured.reader
            val videoThread = Thread({
                runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
                var winStart = System.nanoTime()
                var winFrames = 0
                var openMax = 0L
                var openSum = 0L
                var read = 0L
                try {
                    while (!closed.get() && !sessionOver.get()) {
                        frameReader.readNext(input)
                        val fLen = frameReader.length
                        val fBuf = frameReader.buffer
                        val o = frameReader.offset
                        when (frameReader.type) {
                            SidecarProtocol.TYPE_VIDEO_AU -> {
                                if (fLen > 12) {
                                    val ptsUs = ByteBuffer.wrap(fBuf, o, 8).order(ByteOrder.BIG_ENDIAN).long
                                    val isKey = (frameReader.flags and SidecarProtocol.FLAG_VIDEO_KEYFRAME) != 0
                                    d.submitAccessUnit(fBuf, o + 12, fLen - 12, ptsUs, isKey)
                                }
                                if (way != null) {
                                    // The desktop sends no more than arrives: it goes by this.
                                    read += SidecarCipher.recordSize(fLen)
                                    enqueue(SidecarProtocol.TYPE_ACK, SidecarProtocol.encodePing(read))
                                }
                                winFrames++
                                openSum += frameReader.openNanos
                                if (frameReader.openNanos > openMax) openMax = frameReader.openNanos
                                val el = System.nanoTime() - winStart
                                if (el >= 1_000_000_000L) {
                                    Log.i(
                                        TAG,
                                        String.format(
                                            java.util.Locale.ROOT,
                                            "rx fps=%.1f open_max_ms=%.3f open_avg_us=%.1f via=%s",
                                            winFrames * 1e9 / el, openMax / 1e6, openSum / 1e3 / winFrames, transportLabel
                                        )
                                    )
                                    winStart = System.nanoTime()
                                    winFrames = 0
                                    openMax = 0
                                    openSum = 0
                                }
                            }
                            SidecarProtocol.TYPE_PONG -> {
                                if (fLen >= 8) {
                                    val sentUs = ByteBuffer.wrap(fBuf, o, 8).order(ByteOrder.BIG_ENDIAN).long
                                    val nowUs = System.nanoTime() / 1_000L
                                    val rtt = ((nowUs - sentUs) / 1000f).coerceIn(0f, 999f)
                                    lastPongNs.set(System.nanoTime())
                                    Log.i(TAG, String.format(java.util.Locale.ROOT, "rtt=%.2fms", rtt))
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
            inputEnded.get()?.let { return it }
            val err = readerErr.get()
            if (err != null && !closed.get()) {
                Log.w(TAG, "Sidecar stream ended: ${err.message}")
                // A record that does not open is someone in the middle, not a flaky link.
                return Ended(err.message, retry = !SidecarProtocol.isFinal(err), wasConnected = true)
            }
            return Ended(null, retry = !closed.get(), wasConnected = true)
        } catch (e: Exception) {
            if (!closed.get()) Log.w(TAG, "Sidecar session ended: ${e.message}")
            val answers = e is SidecarProtocol.ClosedWhileAsking
            if (sock != null && !connected && !answers && mayRelay) {
                if (SidecarProtocol.isFinal(e)) strangers.refused(hostUsed, e.message) else strangers.failed(hostUsed)
                return Ended(e.message, retry = !closed.get(), wasConnected = false)
            }
            return Ended(
                e.message,
                retry = !closed.get() && !SidecarProtocol.isFinal(e),
                wasConnected = connected,
                closedAtPreamble = e is SidecarProtocol.ClosedAtPreamble,
                asking = !connected && e is SidecarProtocol.ClosedWhileAsking
            )
        } finally {
            sessionOver.set(true)
            inputChannelJob?.cancel()
            dec?.stop()
            if (decoder === dec) decoder = null
            runCatching { inputSocket?.close() }
            inputSocket = null
            hangUp()
            if (socket === sock) socket = null
            if (relayed === way) relayed = null
        }
    }

    /**
     * Over the relay everything goes on the one connection: what the person does is written here,
     * what comes back is read with the picture. It watches the link as [runDedicatedInputChannel]
     * does, and looks whether the desktop answers without the relay again (the cable all the time,
     * home and the tailnet now and then), which ends this connection for a better one.
     */
    private suspend fun runOverRelay(
        secured: SidecarProtocol.Secured,
        out: DataOutputStream,
        lastPongNs: java.util.concurrent.atomic.AtomicLong,
        sessionOver: AtomicBoolean,
        onEnd: (reason: String?, back: Boolean) -> Unit
    ) {
        val on = { !closed.get() && !sessionOver.get() }
        // Behind one that is not the desktop there may be another that is.
        fun isThere(hosts: List<String>): Boolean {
            var left = strangers.without(hosts)
            while (on()) {
                val (sock, host) = connectFirstAvailable(left, params.port, quiet = true) ?: return false
                if (sock.use { SidecarProtocol.speaks(it) }) {
                    strangers.forget(host)
                    return on()
                }
                left = left - host
            }
            return false
        }
        // One that refused and is there no more: this is another network, or the cable is out.
        fun forgetGone(hosts: List<String>) {
            for (host in hosts - strangers.without(hosts).toSet()) {
                val there = connectFirstAvailable(listOf(host), params.port, quiet = true)
                runCatching { there?.first?.close() }
                if (there == null && on()) strangers.forget(host)
            }
        }
        val cable = scope.launch {
            while (isActive && on()) {
                delay(CABLE_EVERY_MS)
                val usb = candidates(1).filter { it == SidecarTargets.USB_HOST }
                forgetGone(usb)
                if (isThere(usb)) return@launch onEnd(null, true)
            }
        }
        val home = scope.launch {
            while (isActive && on()) {
                delay(HOME_EVERY_MS)
                val all = candidates(1).filter { it != SidecarTargets.USB_HOST }
                forgetGone(all)
                if (isThere(all)) return@launch onEnd(null, true)
            }
        }
        val watch = scope.launch {
            while (isActive && on()) {
                val quietMs = (System.nanoTime() - lastPongNs.get()) / 1_000_000
                if (quietMs >= RELAY_PONG_DEADLINE_MS) {
                    Log.w(TAG, "No Pong for $quietMs ms over the relay: connecting again")
                    return@launch onEnd("Sem resposta do computador por $quietMs ms", false)
                }
                enqueue(SidecarProtocol.TYPE_PING, SidecarProtocol.encodePing(System.nanoTime() / 1_000L))
                delay(PING_EVERY_MS)
            }
        }
        try {
            while (on()) {
                var item = sendQueue.poll(200, TimeUnit.MILLISECONDS) ?: continue
                var together = 0
                while (true) {
                    secured.sealer.write(out, item.first, 0, item.second)
                    if (++together == 16) break
                    item = sendQueue.poll() ?: break
                }
                out.flush()
            }
        } catch (e: java.io.IOException) {
            if (on()) onEnd(e.message, false)
        } finally {
            watch.cancel()
            cable.cancel()
            home.cancel()
        }
    }

    /**
     * Dials every host at once and keeps the best that answers: the first in [hosts] order, or,
     * when a better one is still trying, whichever answered once [DIAL_GRACE_MS] went by. A dead
     * LAN address no longer costs its whole timeout before Tailscale gets a turn.
     */
    private fun connectFirstAvailable(hosts: List<String>, port: Int, quiet: Boolean = false): Pair<Socket, String>? {
        val n = hosts.size
        if (n == 0 || closed.get()) return null
        if (!quiet) _stats.value = _stats.value.copy(statusText = says("Tentando ${hosts.joinToString()} :$port..."))
        val lock = ReentrantLock()
        val changed = lock.newCondition()
        val sockets = arrayOfNulls<Socket>(n)
        val done = BooleanArray(n)
        var picked = false
        for ((i, host) in hosts.withIndex()) {
            Thread({
                val s = try {
                    Socket().apply {
                        tcpNoDelay = true
                        receiveBufferSize = 1024 * 1024
                        runCatching { trafficClass = 0x10 } // IPTOS_LOWDELAY
                        connect(InetSocketAddress(where(host), port), if (host == SidecarTargets.USB_HOST) 600 else 2500)
                    }
                } catch (e: Exception) {
                    if (!quiet) Log.d(TAG, "Candidate $host:$port unreachable: ${e.message}")
                    null
                }
                lock.withLock {
                    if (picked) runCatching { s?.close() } else sockets[i] = s
                    done[i] = true
                    changed.signalAll()
                }
            }, "sidecar-dial-$i").apply { isDaemon = true; start() }
        }
        val t0 = System.nanoTime()
        var firstOkAt = 0L
        lock.withLock {
            while (true) {
                val now = System.nanoTime()
                val best = (0 until n).firstOrNull { sockets[it] != null }
                if (best != null) {
                    if ((0 until best).all { done[it] }) break
                    if (firstOkAt == 0L) firstOkAt = now
                    if (now - firstOkAt >= DIAL_GRACE_MS * 1_000_000L) break
                } else if (done.all { it }) {
                    break
                }
                if (closed.get() || now - t0 >= DIAL_LIMIT_MS * 1_000_000L) break
                changed.await(50, TimeUnit.MILLISECONDS)
            }
            picked = true
            val best = (0 until n).firstOrNull { sockets[it] != null }
            for (i in 0 until n) if (i != best) runCatching { sockets[i]?.close() }
            return best?.let { sockets[it]!! to hosts[it] }
        }
    }

    /**
     * The input channel. It also watches the link: the host answers every Ping, so when no Pong
     * came for [PONG_DEADLINE_MS] the path is gone without a word (Wi-Fi swapped, a route that
     * died). Then, and when the channel can't be opened or breaks, [onLinkLost] gets why, whether
     * connecting again can't help, and whether the channel had been attached; it ends the
     * connection and [runSession] makes a new one. The video socket alone can't tell: a still
     * screen sends nothing for minutes, and a session without input is of no use.
     */
    private suspend fun runDedicatedInputChannel(
        host: String,
        sessionId: String,
        sessionOver: AtomicBoolean,
        onLinkLost: (reason: String?, final: Boolean, attached: Boolean) -> Unit
    ) {
        val s = Socket()
        val lost = AtomicBoolean(false)
        var attached = false
        fun lose(reason: String?, final: Boolean) {
            if (closed.get() || sessionOver.get() || !lost.compareAndSet(false, true)) return
            Log.w(TAG, "Input channel lost: $reason")
            runCatching { s.close() }
            onLinkLost(reason, final, attached)
        }
        try {
            runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
            s.tcpNoDelay = true
            s.sendBufferSize = 64 * 1024
            s.receiveBufferSize = 64 * 1024
            runCatching { s.trafficClass = 0x10 }
            inputSocket = s
            s.connect(InetSocketAddress(where(host), params.port), 2000)

            val inp = DataInputStream(s.getInputStream())
            val rawOut = s.getOutputStream()
            val out = DataOutputStream(rawOut)

            val hello = SidecarProtocol.buildClientHelloJson(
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
            val secured = SidecarProtocol.handshakeOn(s, inp, out, params.token, hello, "input")
            val sh = secured.hello
            if (!sh.ok) {
                lose("Canal de entrada recusado: ${sh.error}", final = false)
                return
            }
            attached = true
            Log.i(TAG, "Dedicated Input/Control TCP channel attached ($host:${params.port}), sealed")
            val lastPongNs = java.util.concurrent.atomic.AtomicLong(System.nanoTime())

            // Dedicated URGENT_DISPLAY Pong reader thread (zero Dispatchers.IO wakeup jitter).
            val pongThread = Thread({
                runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
                try {
                    while (!closed.get() && !sessionOver.get()) {
                        val f = secured.reader.readFrame(inp)
                        if (f.type == SidecarProtocol.TYPE_PONG && f.payload.size >= 8) {
                            lastPongNs.set(System.nanoTime())
                            val sentUs = ByteBuffer.wrap(f.payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                            val nowUs = System.nanoTime() / 1_000L
                            val rtt = ((nowUs - sentUs) / 1000f).coerceIn(0f, 999f)
                            Log.i(TAG, String.format(java.util.Locale.ROOT, "input_rtt=%.2fms", rtt))
                            _stats.value = _stats.value.copy(rttMs = rtt)
                        }
                    }
                } catch (e: Exception) {
                    // A record that does not open is final; a closed or reset channel is a link lost.
                    lose(e.message, SidecarProtocol.isFinal(e))
                }
            }, "sidecar-pong").apply {
                priority = Thread.MAX_PRIORITY
                isDaemon = true
                start()
            }

            // Live 2-second RTT probe safely isolated on the Input socket.
            val pingJob = scope.launch {
                delay(300)
                while (isActive && !closed.get() && !sessionOver.get()) {
                    val quietMs = (System.nanoTime() - lastPongNs.get()) / 1_000_000
                    if (quietMs >= PONG_DEADLINE_MS) {
                        Log.w(TAG, "No Pong for $quietMs ms on $host: the link is gone, connecting again")
                        lose("Sem resposta do host por $quietMs ms", final = false)
                        break
                    }
                    enqueue(SidecarProtocol.TYPE_PING, SidecarProtocol.encodePing(System.nanoTime() / 1_000L))
                    delay(PING_EVERY_MS)
                }
            }

            // Coalesce queued packets (each sealed in its own record) into a single socket.write().
            val batchBuf = java.io.ByteArrayOutputStream(512)
            try {
                while (!closed.get() && !sessionOver.get() && !lost.get()) {
                    val item = sendQueue.poll(200, TimeUnit.MILLISECONDS) ?: continue
                    batchBuf.reset()
                    secured.sealer.write(batchBuf, item.first, 0, item.second)
                    var drained = 0
                    while (drained < 16) {
                        val next = sendQueue.poll() ?: break
                        secured.sealer.write(batchBuf, next.first, 0, next.second)
                        drained++
                    }
                    rawOut.write(batchBuf.toByteArray())
                }
            } finally {
                pingJob.cancel()
                pongThread.interrupt()
            }
        } catch (e: Exception) {
            lose(e.message, SidecarProtocol.isFinal(e))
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
        runCatching { relayed?.close() }
        relayed = null
        scope.cancel()
    }

    companion object {
        private const val TAG = "SidecarClient"
        /** How long a session that was up keeps trying to come back. */
        const val RECONNECT_FOR_MS = 60_000L
        /** How long the first connection keeps trying. */
        const val FIRST_CONNECT_FOR_MS = 15_000L
        /** The same when the relay is tried too: home first, then the desktop is called there. */
        const val FIRST_RELAY_FOR_MS = 40_000L
        /** A Pong over the relay waits behind the picture that is on its way. */
        const val RELAY_PONG_DEADLINE_MS = 10_000L
        /** Over the relay, between two looks for the desktop at the end of the cable, and at home. */
        private const val CABLE_EVERY_MS = 750L
        private const val HOME_EVERY_MS = 10_000L
        /** How long it does while the desktop asks whether this device may come in: a person's time. */
        const val ASKED_FOR_MS = 60_000L
        internal const val ASKING = "Permita este aparelho no computador"
        internal const val ASKED_TOO_LONG = "O computador não permitiu a tempo. Permita este aparelho no computador e abra o Sidecar de novo."

        internal fun limitMs(everConnected: Boolean, asked: Boolean, relay: Boolean = false) = when {
            everConnected -> RECONNECT_FOR_MS
            asked -> ASKED_FOR_MS
            relay -> FIRST_RELAY_FOR_MS
            else -> FIRST_CONNECT_FOR_MS
        }
        private val RETRY_DELAYS_MS = longArrayOf(250, 500, 1_000, 2_000)
        private const val PING_EVERY_MS = 1_000L
        /** No Pong for this long and the link is taken for gone. */
        const val PONG_DEADLINE_MS = 5_000L
        /** The host closed before its preamble this many times in a row: an old lume-sidecar. */
        const val CLOSED_AT_PREAMBLE_TIMES = 3
        /** After a worse host answered, how long a better one still trying gets. */
        const val DIAL_GRACE_MS = 250L
        private const val DIAL_LIMIT_MS = 3_000L
    }
}
