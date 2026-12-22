package com.lume.connect.remote

import android.content.Context
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.provider.Settings
import android.util.Log
import android.view.Display
import com.lume.connect.connection.LumeSettings
import com.lume.connect.shizuku.ShizukuManager
import com.lume.connect.shizuku.ShizukuStatus
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.io.DataInputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.Socket

data class UniversalState(
    /** The desktop waits for this device: it sits beyond an edge there. */
    val wanted: Boolean = false,
    val connected: Boolean = false,
    val inject: Inject = Inject.NONE,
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

    private val _state = MutableStateFlow(UniversalState(inject = inject()))
    val state: StateFlow<UniversalState> = _state.asStateFlow()

    @Volatile
    private var session: Session? = null

    /** `hid` did not work here: not offered again until Shizuku comes back. */
    @Volatile
    private var hidBroken = false

    @Suppress("DEPRECATION")
    private val wifiLock by lazy {
        (context.getSystemService(Context.WIFI_SERVICE) as WifiManager)
            .createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "lume:universal")
            .apply { setReferenceCounted(false) }
    }

    fun start() {
        if (job?.isActive == true) return
        (context.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager)
            .registerDisplayListener(object : DisplayManager.DisplayListener {
                override fun onDisplayAdded(id: Int) {}
                override fun onDisplayRemoved(id: Int) {}
                override fun onDisplayChanged(id: Int) {
                    if (id == Display.DEFAULT_DISPLAY) scope.launch { session?.tellStatus() }
                }
            }, main)
        runCatching {
            (context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager)
                .registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
                    override fun onAvailable(network: Network) {
                        kick.trySend(Unit)
                    }
                })
        }
        scope.launch {
            shizuku.status.collect {
                if (it == ShizukuStatus.READY) hidBroken = false
                changed()
            }
        }
        job = scope.launch { dialForever() }
    }

    /** What the desktop said on [UniversalHosts.TOPIC]. */
    fun announced(payload: String) {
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

    /** The pairing changed: the keys are others. */
    fun restart() {
        session?.close()
        kick.trySend(Unit)
    }

    private fun inject(): Inject = when {
        shizuku.status.value == ShizukuStatus.READY && !hidBroken -> Inject.HID
        PointerService.instance != null -> Inject.TOUCH
        else -> Inject.NONE
    }

    private suspend fun dialForever() {
        var tries = 0
        while (scope.isActive) {
            val target = UniversalHosts.load(context)?.takeIf { it.hosts.isNotEmpty() }
            val cfg = settings.load()
            _state.value = _state.value.copy(wanted = target != null)
            if (target == null || cfg.token.isBlank()) {
                kick.receive()
                continue
            }
            var refused = false
            for (host in target.hosts) {
                val s = Session(host, target.port)
                val why = runCatching { s.run(cfg.token, cfg.deviceId, cfg.deviceName) }.exceptionOrNull()
                s.close()
                if (s.wasUp) {
                    tries = 0
                    Log.i(TAG, "sealed channel over: ${why?.message}")
                    break
                }
                Log.d(TAG, "$host: ${why?.message}")
                refused = refused || why is UniversalChannel.Refused
            }
            // A refusal does not mend itself; the network may, and says so ([kick]).
            val wait = if (refused) RETRY_S.last() else RETRY_S[minOf(tries, RETRY_S.size - 1)]
            tries++
            if (withTimeoutOrNull(wait * 1000L) { kick.receive() } != null) tries = 0
        }
    }

    private inner class Session(private val host: String, private val port: Int) {
        private val sock = Socket()
        private var sealer: UniversalChannel.Sealer? = null
        private var out: OutputStream? = null
        private val hid = arrayOfNulls<OutputStream>(Which.entries.size)
        private var visiting = false
        var wasUp = false
            private set

        fun run(token: String, id: String, name: String) {
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
            try {
                sock.tcpNoDelay = true
                // Expedited forwarding: Wi-Fi sends it ahead of bulk traffic.
                sock.trafficClass = 0xb8
                sock.connect(InetSocketAddress(host, port), CONNECT_MS)
                sock.soTimeout = HANDSHAKE_MS
                val input = DataInputStream(sock.getInputStream().buffered(8192))
                val output = sock.getOutputStream()
                val keys = UniversalChannel.dial(input, output, token, id, name)
                synchronized(this) {
                    sealer = UniversalChannel.Sealer(keys.device)
                    out = output
                }
                wasUp = true
                session = this
                _state.value = _state.value.copy(connected = true)
                Log.i(TAG, "sealed channel to $host")
                tellStatus()
                val reader = UniversalChannel.Reader(keys.desktop, input)
                sock.soTimeout = IDLE_SILENCE_MS
                while (true) take(FromDesktop.decode(reader.next()) ?: continue)
            } finally {
                over()
            }
        }

        private fun take(m: FromDesktop) {
            when (m) {
                is FromDesktop.Ping -> say(ToDesktop.pong(m.n))
                FromDesktop.Enter -> {
                    visiting = true
                    // The desktop pings four times a second meanwhile.
                    sock.soTimeout = VISIT_SILENCE_MS
                    runCatching { wifiLock.acquire() }
                    PointerService.instance?.takeIf { hid[0] == null }?.take(m)
                }
                FromDesktop.Leave -> {
                    leave()
                    sock.soTimeout = IDLE_SILENCE_MS
                }
                is FromDesktop.HidOpen -> open(m)
                is FromDesktop.HidLine -> write(m.which, m.line)
                is FromDesktop.HidClose -> shut(m.which)
                is FromDesktop.Pointer, is FromDesktop.Text, is FromDesktop.Key -> PointerService.instance?.take(m)
            }
        }

        private fun leave() {
            if (!visiting) return
            visiting = false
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
                _state.value = _state.value.copy(connected = false)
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
        private const val CONNECT_MS = 2_000
        private const val HANDSHAKE_MS = 2_000
        /** The desktop pings every 25 s, and four times a second during a visit. */
        private const val IDLE_SILENCE_MS = 60_000
        private const val VISIT_SILENCE_MS = 1_500
        private const val HID_CHECK_MS = 900L
        private val RETRY_S = longArrayOf(1, 2, 5, 15, 60, 300)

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
