package com.lume.connect.remote

import android.content.Context
import android.database.ContentObserver
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.Display
import com.lume.connect.connection.HomeAddress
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
import java.net.StandardSocketOptions
import java.nio.ByteBuffer
import java.nio.channels.DatagramChannel
import java.util.concurrent.ConcurrentHashMap

data class UniversalState(
    /** There is a key to do it with ([PairRecord]). Without it, the cable only. */
    val possible: Boolean = false,
    /** The desktop waits for this device: it sits beyond an edge there. */
    val wanted: Boolean = false,
    val connected: Boolean = false,
    /** Connected by Tailscale, from another network. */
    val far: Boolean = false,
    /** Connected, and the desktop goes by the cable. */
    val cable: Boolean = false,
    /** The desktop is not on this network, and could be reached if Tailscale were on here. */
    val tailscaleOff: Boolean = false,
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
    /** The Wi-Fi, cabled and VPN networks up: the desktop is on none of the others. */
    private val lan: MutableSet<Network> = ConcurrentHashMap.newKeySet()
    /** Of them, the VPNs. */
    private val vpns: MutableSet<Network> = ConcurrentHashMap.newKeySet()

    private val onDisplay = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(id: Int) {}
        override fun onDisplayRemoved(id: Int) {}
        override fun onDisplayChanged(id: Int) {
            if (id == Display.DEFAULT_DISPLAY) scope.launch { session?.tellStatus() }
        }
    }
    /** What the pointer does with a mouse: its speed, whether it accelerates. */
    private val onPointer = object : ContentObserver(main) {
        override fun onChange(self: Boolean) = changed()
    }
    private val onNetwork = Networks(vpn = false)
    private val onVpn = Networks(vpn = true)

    private inner class Networks(private val vpn: Boolean) : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            lan += network
            if (vpn) vpns += network else session?.homeAgain()
            kick.trySend(Unit)
        }

        override fun onLost(network: Network) {
            lan -= network
            vpns -= network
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

    /** Whether Android accelerates a mouse here; null: not known, taken to be as its version does. */
    @Volatile
    private var flat: Boolean? = null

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
        for (key in FLAT_AT_0 + "pointer_speed") {
            runCatching { context.contentResolver.registerContentObserver(Settings.System.getUriFor(key), false, onPointer) }
        }
        runCatching {
            networks().registerNetworkCallback(
                NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                    .addTransportType(NetworkCapabilities.TRANSPORT_ETHERNET)
                    .build(),
                onNetwork,
            )
            // Tailscale, for a desktop that listens there too.
            networks().registerNetworkCallback(
                NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_VPN)
                    .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                    .build(),
                onVpn,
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
        context.contentResolver.unregisterContentObserver(onPointer)
        runCatching { networks().unregisterNetworkCallback(onNetwork) }
        runCatching { networks().unregisterNetworkCallback(onVpn) }
        lan.clear()
        vpns.clear()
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
        scope.launch { readFlat() }
    }

    private fun android() = Build.VERSION.SDK_INT or if (flat == true) Ballistics.FLAT else 0

    /** Shizuku asks: an app is not told of settings that are not public. */
    private suspend fun readFlat() {
        if (shizuku.status.value != ShizukuStatus.READY) return
        val said = shizuku.execChecked(FLAT_AT_0.joinToString("; ") { "settings get system $it" }).getOrNull() ?: return
        val now = said.lines().any { it.trim() == "0" }
        if (flat == now) return
        flat = now
        Log.i(TAG, "the mouse is ${if (now) "not " else ""}accelerated here")
        session?.tellAndroid()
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
            // Without a Wi-Fi or without Tailscale, what is only there is not waited for.
            val atHome = (lan - vpns).isNotEmpty()
            for (host in target.hosts.filter { if (HomeAddress.isTailnet(it)) vpns.isNotEmpty() else atHome }) {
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
            _state.value = _state.value.copy(
                tailscaleOff = upMs == null && vpns.isEmpty() && target.hosts.any(HomeAddress::isTailnet),
            )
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
        /** By Tailscale, and a Wi-Fi came up since: it may be home's. */
        @Volatile
        private var better = false
        private var motion: UniversalMotion? = null
        private val glide = Glide(System::nanoTime, Ballistics(android())) { write(Which.MOUSE, it) }
        private var datagrams: DatagramChannel? = null
        @Volatile
        private var motionPort = 0
        /** When the desktop was last heard, and the last line its keyboard got. */
        @Volatile
        private var heard = 0L
        private var keysLine: ByteArray? = null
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
                _state.value = _state.value.copy(connected = true, far = HomeAddress.isTailnet(host), tailscaleOff = false)
                Log.i(TAG, "sealed channel to ${host.hostAddress}")
                tellStatus()
                scope.launch { readFlat() }
                val moves = UniversalMotion(keys, SystemClock::elapsedRealtime, glide::way, ::take, ::inTurn)
                motion = moves
                Thread({
                    Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
                    glide.run()
                }, "lume-universal-glide").start()
                listen(moves)
                val reader = UniversalChannel.Reader(keys.desktop, input)
                sock.soTimeout = idleSilence()
                while (true) {
                    val m = reader.next()
                    heard = SystemClock.elapsedRealtime()
                    synchronized(moves) {
                        when (m[0].toInt()) {
                            STEP -> moves.byChannel(ByteBuffer.wrap(m, 1, m.size - 1).slice())
                            PLACE -> moves.placeByChannel(ByteBuffer.wrap(m, 1, m.size - 1).slice())
                            else -> FromDesktop.decode(m)?.let(::inTurn)
                        }
                    }
                }
            } finally {
                over()
                // The thread is of a pool.
                Process.setThreadPriority(before)
            }
        }

        /** The datagrams: an old desktop does not understand where, and sends none. */
        private fun listen(moves: UniversalMotion) {
            val c = runCatching {
                DatagramChannel.open().apply {
                    setOption(StandardSocketOptions.IP_TOS, 0xb8)
                    bind(InetSocketAddress(sock.localAddress, 0))
                }
            }.getOrNull() ?: return
            datagrams = c
            Thread({
                Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
                runCatching { read(c, moves) }
                runCatching { c.close() }
            }, "lume-universal-motion").start()
            motionPort = (c.localAddress as InetSocketAddress).port
            tellAndroid()
        }

        fun tellAndroid() {
            glide.accel.android = android()
            if (motionPort != 0) say(ToDesktop.motion(motionPort, glide.accel.android))
        }

        private fun read(c: DatagramChannel, moves: UniversalMotion) {
            val buf = ByteBuffer.allocate(2048)
            while (true) {
                val all = ArrayList<ByteArray>(1)
                c.configureBlocking(true)
                var from = c.receive(buf)
                // What came together is taken together.
                c.configureBlocking(false)
                var next = from
                while (next != null) {
                    buf.flip()
                    if ((next as InetSocketAddress).address == host) {
                        from = next
                        all += ByteArray(buf.remaining()).also { buf.get(it) }
                    }
                    buf.clear()
                    next = if (all.size < 64) c.receive(buf) else null
                }
                val answer = synchronized(moves) { moves.datagrams(all) }
                if (answer != null) {
                    heard = SystemClock.elapsedRealtime()
                    c.send(ByteBuffer.wrap(answer), from)
                }
            }
        }

        /** While the visit lasts: a desktop that is not heard does not let go of what it holds. */
        private fun watch() = scope.launch {
            var keys = false
            var all = false
            while (visiting && isActive) {
                kotlinx.coroutines.delay(200)
                val quiet = SystemClock.elapsedRealtime() - heard
                if (quiet < KEYS_QUIET_MS) {
                    if (keys) Log.i(TAG, "heard again")
                    keys = false
                    all = false
                    continue
                }
                if (!keys) {
                    keys = true
                    Log.i(TAG, "nothing heard for $quiet ms")
                    letGo(false)
                }
                if (!all && quiet >= ALL_QUIET_MS) {
                    all = true
                    letGo(true)
                }
            }
        }

        private fun letGo(all: Boolean) {
            if (hid[Which.MOUSE.ordinal] == null) {
                PointerService.instance?.letGo(all)
                return
            }
            keysLine?.takeIf { !it.contentEquals(UniversalMotion.KEYS_UP) }?.let { glide.step { write(Which.KEYBOARD, UniversalMotion.KEYS_UP) } }
            if (all && motion?.buttons != 0) glide.step { write(Which.MOUSE, UniversalMotion.mouse(0, 0, 0, 0, 0)) }
        }

        private fun idleSilence() = if (resting) REST_SILENCE_MS else IDLE_SILENCE_MS

        /** What is of the mouse and the keyboard goes after the motion that came before it. */
        private fun inTurn(m: FromDesktop) = when (m) {
            is FromDesktop.HidLine -> glide.step(Glide.holdOf(m.line)) { take(m) }
            is FromDesktop.HidOpen, is FromDesktop.HidClose -> glide.step { take(m) }
            else -> take(m)
        }

        private fun take(m: FromDesktop) {
            if (paused && m !is FromDesktop.Ping && m !is FromDesktop.Rest && m !is FromDesktop.HidClose && m != FromDesktop.Leave && m != FromDesktop.Resume) return
            when (m) {
                is FromDesktop.Ping -> say(ToDesktop.pong(m.n))
                FromDesktop.Enter -> {
                    visiting = true
                    _state.value = _state.value.copy(visited = true)
                    // The desktop pings four times a second meanwhile.
                    sock.soTimeout = VISIT_SILENCE_MS
                    watch()
                    runCatching { wifiLock.acquire() }
                    PointerService.instance?.takeIf { hid[0] == null }?.take(m)
                }
                FromDesktop.Leave -> {
                    leave()
                    sock.soTimeout = idleSilence()
                    if (better) close()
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

        /** Home's network is quicker, and is dialled first. A visit goes on to its end. */
        fun homeAgain() {
            if (!HomeAddress.isTailnet(host)) return
            better = true
            if (!visiting) close()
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
            val t0 = SystemClock.elapsedRealtime()
            val pipe = shizuku.openHid()
            Log.i(TAG, "${m.which} made in ${SystemClock.elapsedRealtime() - t0} ms")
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
                if (which == Which.KEYBOARD) keysLine = line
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
            val speed = pointerSpeed(context)
            glide.accel.setting = speed
            say(ToDesktop.status(w, h, speed, inject()))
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
            runCatching { datagrams?.close() }
            glide.close()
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
        private const val VISIT_SILENCE_MS = 6_000
        /** Not heard for this long: the keys come up, and then the buttons too. */
        private const val KEYS_QUIET_MS = 800L
        private const val ALL_QUIET_MS = 1_500L
        /** Messages of [UniversalMotion] on the channel. */
        private const val STEP = 0x0b
        private const val PLACE = 0x0c
        private const val HID_CHECK_MS = 900L
        /** What turns the acceleration of a mouse off: Samsung's setting, Android's own. */
        private val FLAT_AT_0 = listOf("enhance_pointer_precision", "mouse_pointer_acceleration_enabled")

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
