package com.lume.connect.remote

import android.content.Context
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.Display
import com.lume.connect.connection.LumeSettings
import com.lume.connect.pair.PairFormat
import com.lume.connect.pair.PairRecord
import com.lume.connect.shizuku.ShizukuManager
import com.lume.connect.shizuku.ShizukuStatus
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.io.DataInputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.util.concurrent.ConcurrentHashMap

data class UniversalState(
    /** There is a key to do it with ([PairRecord]). Without it, the cable only. */
    val possible: Boolean = false,
    /** The desktop waits for this device: it sits beyond an edge there. */
    val wanted: Boolean = false,
    val connected: Boolean = false,
    /** Connected, and the desktop goes by the cable. */
    val cable: Boolean = false,
    val inject: Inject = Inject.NONE,
    /** The desktop's pointer is here now. */
    val visited: Boolean = false,
)

/**
 * This device's end of Universal Control without the cable: dials the desktop while it waits for
 * this device ([UniversalHosts]), and hands what comes to a real mouse and keyboard (`hid`, run
 * by Shizuku) or, without Shizuku, to [PointerService].
 */
class UniversalLink(
    private val context: Context,
    private val settings: LumeSettings,
    private val shizuku: ShizukuManager,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val main = Handler(Looper.getMainLooper())
    private val kick = Channel<Unit>(Channel.CONFLATED)
    private var job: Job? = null
    private var watching: Job? = null
    /** The Wi-Fi and cabled networks up: the desktop is on none of the others. */
    private val lan: MutableSet<Network> = ConcurrentHashMap.newKeySet()

    private val onDisplay = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(id: Int) {}
        override fun onDisplayRemoved(id: Int) {}
        override fun onDisplayChanged(id: Int) {
            if (id == Display.DEFAULT_DISPLAY) scope.launch { session?.tellStatus() }
        }
    }
    private val onNetwork = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            lan += network
            kick.trySend(Unit)
        }

        override fun onLost(network: Network) {
            lan -= network
        }
    }

    @Volatile
    private var session: Session? = null

    /** `hid` did not work here: not offered again until Shizuku comes back. */
    @Volatile
    private var hidBroken = false

    /** By the person, from here ([pause]). Kept: a restart of the app does not bring it back. */
    @Volatile
    private var paused = prefs().getBoolean(PAUSED, false)

    private val _state = MutableStateFlow(UniversalState(inject = inject()))
    val state: StateFlow<UniversalState> = _state.asStateFlow()

    /** Android grants it only while this app is the one in front: in most visits it does nothing. */
    @Suppress("DEPRECATION")
    private val wifiLock by lazy {
        (context.getSystemService(Context.WIFI_SERVICE) as WifiManager)
            .createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "lume:universal")
            .apply { setReferenceCounted(false) }
    }

    fun start() {
        if (job?.isActive == true) return
        displays().registerDisplayListener(onDisplay, main)
        runCatching {
            networks().registerNetworkCallback(
                NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                    .addTransportType(NetworkCapabilities.TRANSPORT_ETHERNET)
                    .build(),
                onNetwork,
            )
        }
        watching = scope.launch {
            shizuku.status.collect {
                if (it == ShizukuStatus.READY) hidBroken = false
                changed()
            }
        }
        // Another key, or none: the session of the last one ends now.
        PairRecord.of(context).onChange = ::restart
        job = scope.launch { dialForever() }
    }

    /** With the service that started it: nothing is dialled or listened to any more. */
    fun stop() {
        if (job == null) return
        job?.cancel()
        watching?.cancel()
        job = null
        watching = null
        displays().unregisterDisplayListener(onDisplay)
        runCatching { networks().unregisterNetworkCallback(onNetwork) }
        lan.clear()
        // Ends the read under way, and with it whatever was held.
        session?.close()
    }

    private fun key() = PairRecord.of(context).forUse(PairFormat.Use.UNIVERSAL)

    private fun displays() = context.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager

    private fun networks() = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager

    /** What the desktop said on [UniversalHosts.TOPIC]. */
    fun announced(payload: String) {
        if (key() == null) return
        val hosts = UniversalHosts.parse(payload) ?: return
        UniversalHosts.keep(context, payload)
        if (hosts.hosts.isEmpty()) session?.close()
        kick.trySend(Unit)
    }

    /** What can take the pointer here may have changed. */
    fun changed() {
        _state.value = _state.value.copy(inject = inject())
        scope.launch { session?.tellStatus() }
    }

    /**
     * This device takes nothing of the desktop's mouse until it is told to again. What there is of
     * it here goes now, network or not; the desktop is told, so it does not come by the cable. Its
     * place at the edge there stays.
     */
    fun pause(on: Boolean) {
        paused = on
        prefs().edit().putBoolean(PAUSED, on).apply()
        _state.value = _state.value.copy(inject = inject())
        scope.launch {
            session?.run {
                tellStatus()
                if (on) drop()
            }
        }
    }

    private fun prefs() = context.getSharedPreferences("lume_universal", Context.MODE_PRIVATE)

    /** The pairing changed: the keys are others. */
    fun restart() {
        session?.close()
        kick.trySend(Unit)
    }

    private fun inject(): Inject = when {
        paused -> Inject.PAUSED
        shizuku.status.value == ShizukuStatus.READY && !hidBroken -> Inject.HID
        PointerService.instance != null -> Inject.TOUCH
        else -> Inject.NONE
    }

    private suspend fun dialForever() {
        val redial = Redial()
        while (currentCoroutineContext().isActive) {
            val key = key()
            val target = UniversalHosts.target(context, key)
            val cfg = settings.load()
            _state.value = _state.value.copy(possible = key != null, wanted = target != null)
            if (target == null) {
                kick.receive()
                continue
            }
            var refused = false
            var upMs: Long? = null
            for (host in target.hosts) {
                val s = Session(host, target.port)
                val why = runCatching { s.run(target.key, cfg.deviceId, cfg.deviceName) }.exceptionOrNull()
                s.close()
                if (s.wasUp) {
                    upMs = SystemClock.elapsedRealtime() - s.upSince
                    Log.i(TAG, "sealed channel over: ${why?.message}")
                    break
                }
                Log.d(TAG, "${host.hostAddress}: ${why?.message}")
                refused = refused || why is UniversalChannel.Refused
            }
            // The network and the desktop say when they change ([kick]). Away from any Wi-Fi
            // there is nothing to find by trying again.
            val wait = redial.after(refused, upMs)
            val kicked = if (lan.isEmpty()) kick.receive() else withTimeoutOrNull(wait) { kick.receive() }
            if (kicked != null) redial.reset()
        }
    }

    private inner class Session(private val host: InetAddress, private val port: Int) {
        private val sock = Socket()
        private var sealer: UniversalChannel.Sealer? = null
        private var out: OutputStream? = null
        private val hid = arrayOfNulls<OutputStream>(Which.entries.size)
        @Volatile
        private var visiting = false
        private var resting = false
        var wasUp = false
            private set
        var upSince = 0L
            private set

        fun run(key: ByteArray, id: String, name: String) {
            val before = Process.getThreadPriority(Process.myTid())
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
            try {
                sock.tcpNoDelay = true
                // Expedited forwarding: Wi-Fi sends it ahead of bulk traffic.
                sock.trafficClass = 0xb8
                sock.connect(InetSocketAddress(host, port), CONNECT_MS)
                sock.soTimeout = HANDSHAKE_MS
                val input = DataInputStream(sock.getInputStream().buffered(8192))
                val output = sock.getOutputStream()
                val keys = UniversalChannel.dial(input, output, key, id, name)
                synchronized(this) {
                    sealer = UniversalChannel.Sealer(keys.device)
                    out = output
                }
                wasUp = true
                upSince = SystemClock.elapsedRealtime()
                session = this
                // Stopped meanwhile, or the key went: nobody would close it.
                if (job == null || key()?.contentEquals(key) != true) return
                _state.value = _state.value.copy(connected = true)
                Log.i(TAG, "sealed channel to ${host.hostAddress}")
                tellStatus()
                val reader = UniversalChannel.Reader(keys.desktop, input)
                sock.soTimeout = idleSilence()
                while (true) take(FromDesktop.decode(reader.next()) ?: continue)
            } finally {
                over()
                // The thread is of a pool.
                Process.setThreadPriority(before)
            }
        }

        private fun idleSilence() = if (resting) REST_SILENCE_MS else IDLE_SILENCE_MS

        private fun take(m: FromDesktop) {
            if (paused && m !is FromDesktop.Ping && m !is FromDesktop.Rest && m !is FromDesktop.HidClose && m != FromDesktop.Leave && m != FromDesktop.Resume) return
            when (m) {
                is FromDesktop.Ping -> say(ToDesktop.pong(m.n))
                FromDesktop.Enter -> {
                    visiting = true
                    _state.value = _state.value.copy(visited = true)
                    // The desktop pings four times a second meanwhile.
                    sock.soTimeout = VISIT_SILENCE_MS
                    runCatching { wifiLock.acquire() }
                    PointerService.instance?.takeIf { hid[0] == null }?.take(m)
                }
                FromDesktop.Leave -> {
                    leave()
                    sock.soTimeout = idleSilence()
                }
                is FromDesktop.Rest -> {
                    resting = m.on
                    _state.value = _state.value.copy(cable = m.on)
                    if (!visiting) sock.soTimeout = idleSilence()
                }
                FromDesktop.Resume -> pause(false)
                is FromDesktop.HidOpen -> open(m)
                is FromDesktop.HidLine -> write(m.which, m.line)
                is FromDesktop.HidClose -> shut(m.which)
                is FromDesktop.Pointer, is FromDesktop.Text, is FromDesktop.Key -> PointerService.instance?.take(m)
            }
        }

        /** The mouse and the keyboard go, and what they held with them. */
        fun drop() {
            Which.entries.forEach(::shut)
            leave()
        }

        private fun leave() {
            if (!visiting) return
            visiting = false
            _state.value = _state.value.copy(visited = false)
            runCatching { wifiLock.release() }
            PointerService.instance?.take(FromDesktop.Leave)
        }

        private fun open(m: FromDesktop.HidOpen) {
            shut(m.which)
            val pipe = shizuku.openHid()
            if (pipe == null) {
                lost(m.which)
                return
            }
            hid[m.which.ordinal] = ParcelFileDescriptor.AutoCloseOutputStream(pipe)
            write(m.which, m.lines)
            // `hid` that cannot work ends at once: a blank line finds the pipe closed.
            scope.launch {
                kotlinx.coroutines.delay(HID_CHECK_MS)
                write(m.which, byteArrayOf('\n'.code.toByte()))
            }
        }

        private fun write(which: Which, line: ByteArray) {
            val failed = synchronized(hid) {
                val o = hid[which.ordinal] ?: return
                runCatching { o.write(line) }.isFailure
            }
            if (failed) lost(which)
        }

        private fun lost(which: Which) {
            Log.w(TAG, "hid gone: $which")
            shut(which)
            if (which == Which.MOUSE) {
                hidBroken = true
                changed()
            }
            say(ToDesktop.hidGone(which))
        }

        /** The device goes with its pipe. */
        private fun shut(which: Which) = synchronized(hid) {
            hid[which.ordinal]?.let { runCatching { it.close() } }
            hid[which.ordinal] = null
        }

        fun tellStatus() {
            val (w, h) = screen(context)
            say(ToDesktop.status(w, h, pointerSpeed(context), inject()))
        }

        private fun say(m: ByteArray) {
            val failed = synchronized(this) {
                val s = sealer ?: return
                runCatching { out?.write(s.seal(m)) }.isFailure
            }
            if (failed) close()
        }

        /** Whatever was held is let go. */
        private fun over() {
            if (session === this) {
                session = null
                _state.value = _state.value.copy(connected = false, cable = false)
            }
            leave()
            Which.entries.forEach(::shut)
        }

        fun close() {
            runCatching { sock.close() }
        }
    }

    companion object {
        private const val TAG = "LumeUniversal"
        private const val PAUSED = "paused"
        private const val CONNECT_MS = 2_000
        private const val HANDSHAKE_MS = 2_000
        /** The desktop pings every 25 s, and four times a second during a visit. */
        private const val IDLE_SILENCE_MS = 60_000
        /** On the cable it pings every 10 min. */
        private const val REST_SILENCE_MS = 660_000
        private const val VISIT_SILENCE_MS = 1_500
        private const val HID_CHECK_MS = 900L

        /** The built-in screen in px, as it is turned now. */
        @Suppress("DEPRECATION")
        internal fun screen(ctx: Context): Pair<Int, Int> {
            val dm = ctx.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager
            val p = Point()
            dm.getDisplay(Display.DEFAULT_DISPLAY).getRealSize(p)
            return p.x.coerceAtLeast(1) to p.y.coerceAtLeast(1)
        }

        private fun pointerSpeed(ctx: Context): Int? =
            runCatching { Settings.System.getInt(ctx.contentResolver, "pointer_speed") }.getOrNull()
    }
}
