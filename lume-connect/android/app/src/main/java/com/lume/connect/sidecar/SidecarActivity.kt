package com.lume.connect.sidecar

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.graphics.Color as AndroidColor
import android.graphics.RectF
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.compose.setContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Undo
import androidx.compose.material.icons.outlined.AspectRatio
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Keyboard
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material.icons.outlined.LockOpen
import androidx.compose.material.icons.outlined.Mouse
import androidx.compose.material.icons.outlined.Speed
import androidx.compose.material.icons.outlined.TouchApp
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.lifecycleScope
import com.lume.connect.LumeApp
import com.lume.connect.inuse.Road
import com.lume.connect.inuse.Turn
import com.lume.connect.pair.PairFormat
import com.lume.connect.pair.PairRecord
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

/**
 * Fullscreen Apple Sidecar-inspired display surface with:
 * - Zero-queue low-latency MediaCodec rendering onto a native `SurfaceView`
 * - Native 10-finger Wayland multitouch + full S-Pen/stylus (pressure, tilt, hover, palm rejection)
 * - Artemis-inspired Natural Trackpad mode & Direct Mouse mode
 * - Retractable glassmorphic Sidecar sidebar (sticky Ctrl/Alt/Super/Shift, keyboard, undo, perf HUD)
 */
class SidecarActivity : ComponentActivity() {

    private var client: SidecarClient? = null
    private lateinit var inputController: SidecarInputController
    private var connectParams: SidecarConnectParams? = null
    /** The question this session is the yes of; 0: none. Not asked for again when the screen is recreated. */
    private var sessionOf = 0
    private var videoContainerView: SidecarSurfaceView? = null
    /** Whether the desktop is shown: before, and after it fails, a pen hovers the app's screen. */
    @Volatile
    private var streamConnected = false
    /** Where the app's own controls are over the desktop, in window pixels. */
    private val penHoverBlockers = HashMap<String, android.graphics.Rect>()
    private var casRenderer: SidecarCasRenderer? = null
    private var directDisplaySurface: Surface? = null
    private var lastViewportW: Int = 1
    private var lastViewportH: Int = 1
    private var lastVideoW: Int = 1920
    /** The size choice the stream is at now (from the intent or the button), for the sidebar. */
    private var streamLongEdge: Int = SidecarResolution.DEFAULT_LONG_EDGE
    private var lastVideoH: Int = 1200

    /** "Prender no Sidecar" (see [SidecarLock]). */
    private val locked = mutableStateOf(false)
    /** Whether Android pinned the screen too (home, recents and the shade held). */
    private val pinned = mutableStateOf(false)
    /** Locked but not pinned because Android would lock the tablet at the end (see [SidecarLock.mayPin]). */
    private val pinSkipped = mutableStateOf(false)
    /** Let go, but Android's pin was left on (see [SidecarLock.unpin]): the hint says how to unpin. */
    private val leftPinned = mutableStateOf(false)
    private val openedAt = SystemClock.elapsedRealtime()
    private val lockBack = object : OnBackPressedCallback(false) {
        override fun handleOnBackPressed() {
            Log.i(LOCK_TAG, "back swallowed: the Sidecar is locked")
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enterImmersiveMode()
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        val params = when (val extracted = extractParams(intent)) {
            is SidecarConnectParams -> extracted
            else -> {
                val reason = (extracted as SidecarTargets.Plan.Refuse).reason
                Toast.makeText(this, reason, Toast.LENGTH_LONG).show()
                finish()
                return
            }
        }
        // Opened from the question: the desktop hears a yes only now.
        val asked = intent.getIntExtra(SidecarAsk.EXTRA_ASK, 0)
        val before = savedInstanceState?.getInt(STATE_ASKED, 0) ?: 0
        if (asked != 0 && asked != before && !(application as LumeApp).sidecarAsk.answered(asked, true)) {
            // Too late, or the app was started again since.
            SidecarAsk.tellOver(this)
            finish()
            return
        }
        sessionOf = asked
        // One session at a time: another of these screens, under the app's others or on its way out,
        // ends here. Its own onDestroy comes only after this one is up.
        current?.takeIf { it !== this }?.let {
            it.client?.close()
            it.finish()
        }
        current = this
        connectParams = params
        streamLongEdge = SidecarResolution.longEdgeOf(params.width, params.height, physLongEdge())
        onBackPressedDispatcher.addCallback(this, lockBack)
        restoreLock(savedInstanceState)
        val sidecarClient = SidecarClient(params, relay())
        client = sidecarClient

        inputController = SidecarInputController(
            sendTouch = { sidecarClient.sendTouch(it) },
            sendStylus = { sidecarClient.sendStylus(it) },
            sendPointer = { k, b, x, y, sx, sy -> sidecarClient.sendPointer(k, b, x, y, sx, sy) },
            sendGesture = { sidecarClient.sendGesture(it) }
        )

        // The PC gone, the tablet is Android's again: nobody is left locked over a dead session.
        lifecycleScope.launch {
            var wasConnected = false
            sidecarClient.stats.collect { st ->
                if (wasConnected && !st.connected) letGo("connection lost")
                if (current === this@SidecarActivity && st.connected != wasConnected) {
                    (application as LumeApp).inUse.sidecar(if (st.connected) Turn(openedAt, (application as LumeApp).inUse.desktop(), roadOf(st.hostUsed)) else null)
                }
                wasConnected = st.connected
            }
        }

        // Close cleanly if desktop sends `sidecar_stop`.
        val app = application as? LumeApp
        if (app != null) {
            lifecycleScope.launch {
                app.connectionManager.sidecarStopEvents.collectLatest {
                    letGo("sidecar_stop")
                    finish()
                }
            }
        }

        setContent {
            SidecarScreen(
                client = sidecarClient,
                inputController = inputController,
                onSurfaceReady = { displaySurface, vw, vh ->
                    directDisplaySurface = displaySurface
                    lastViewportW = vw
                    lastViewportH = vh
                    lastVideoW = params.width
                    lastVideoH = params.height
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        runCatching {
                            displaySurface.setFrameRate(
                                params.fps.toFloat(),
                                Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE
                            )
                        }
                    }
                    // Default to zero-hop direct MediaCodec -> SurfaceView (Qualcomm HWC hardware
                    // overlay: 0.0ms GPU hop, zero eglSwapBuffers VSync stalls). CAS can be
                    // hot-swapped live from the sidebar via MediaCodec.setOutputSurface().
                    sidecarClient.attachSurfaceAndStart(displaySurface)
                },
                onViewportChanged = { vw, vh ->
                    lastViewportW = vw
                    lastViewportH = vh
                    casRenderer?.setViewportSize(vw, vh)
                },
                onVideoSizeChanged = { w, h ->
                    lastVideoW = w
                    lastVideoH = h
                    casRenderer?.setVideoSize(w, h)
                },
                onToggleCas = { level ->
                    // 0 = Direct HWC zero-hop (lowest latency), 1 = CAS Med (0.50), 2 = CAS High (0.85)
                    val disp = directDisplaySurface
                    if (level == 0) {
                        if (disp != null && casRenderer != null) {
                            sidecarClient.setOutputSurface(disp)
                            casRenderer?.stop()
                            casRenderer = null
                        }
                    } else if (disp != null) {
                        val cas = casRenderer ?: SidecarCasRenderer(disp).apply {
                            setViewportSize(lastViewportW, lastViewportH)
                            setVideoSize(lastVideoW, lastVideoH)
                            val target = startAndGetInputSurface()
                            if (target != null) {
                                sidecarClient.setOutputSurface(target)
                            }
                        }.also { casRenderer = it }
                        cas.casEnabled = true
                        cas.sharpness = if (level == 2) 0.85f else 0.50f
                        cas.requestRedraw()
                    }
                },
                resolutionLabel = SidecarResolution.label(streamLongEdge),
                onCycleResolution = {
                    // The next size, live: the PC resizes the screen and keeps the desktop area
                    // (its scale follows the size) and remembers it in sidecar.json.
                    val next = SidecarResolution.next(streamLongEdge)
                    streamLongEdge = next
                    getSharedPreferences(RES_PREFS, MODE_PRIVATE).edit().putInt(RES_LONG_EDGE, next).apply()
                    val (w, h) = computeStreamResolution(next)
                    sidecarClient.requestResize(w, h)
                    SidecarResolution.label(next)
                },
                onDisconnect = { disconnect() },
                onRegisterSurfaceView = { view ->
                    videoContainerView = view
                    view.setEdgesLocked(locked.value)
                },
                locked = locked,
                pinned = pinned,
                onLock = { setLocked(it, if (it) "Prender" else "held") },
                leftPinned = leftPinned,
                pinSkipped = pinSkipped,
                pinHintSeen = { hintSeen("pin_hint_seen") },
                onRawKeyboard = { toggleRawKeyboard() },
                lockHintSeen = { lockHintSeen() },
                onConnectedChanged = { connected -> streamConnected = connected },
                onHoverBlocker = { key, rect ->
                    if (rect == null) penHoverBlockers.remove(key) else penHoverBlockers[key] = rect
                }
            )
        }
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        val evdev = EvdevKey.fromAndroidKeyCode(keyCode)
        if (evdev != null) {
            client?.sendKey(evdev, pressed = true)
            return true
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent?): Boolean {
        val evdev = EvdevKey.fromAndroidKeyCode(keyCode)
        if (evdev != null) {
            client?.sendKey(evdev, pressed = false)
            return true
        }
        return super.onKeyUp(keyCode, event)
    }

    /** Locked, every key is decided by [SidecarLock.route] before any view sees it. */
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (!locked.value) return super.dispatchKeyEvent(event)
        if (event.action == KeyEvent.ACTION_MULTIPLE && event.keyCode == KeyEvent.KEYCODE_UNKNOWN) {
            event.characters?.let { client?.sendText(it) }
            return true
        }
        return when (val r = SidecarLock.route(event.keyCode, locked = true)) {
            is SidecarLock.Route.ToPc -> {
                // The compositor repeats a held key itself.
                if (event.action == KeyEvent.ACTION_UP) client?.sendKey(r.evdev, pressed = false)
                else if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) client?.sendKey(r.evdev, pressed = true)
                true
            }
            SidecarLock.Route.Swallow -> true
            SidecarLock.Route.System -> super.dispatchKeyEvent(event)
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) enterImmersiveMode()
        if (hasFocus) refreshPinned()
    }

    override fun onStart() {
        super.onStart()
        if (locked.value) SamsungSystemKeys.request(this, true)
    }


    /**
     * Turns "Prender no Sidecar" on or off. Off by the user only through the held lock button; off
     * by the app when the session ends ([letGo]), so nobody is left locked without a lock button.
     */
    private fun setLocked(on: Boolean, why: String) {
        if (locked.value == on) return
        locked.value = on
        lockBack.isEnabled = on
        videoContainerView?.setEdgesLocked(on)
        if (on) {
            leftPinned.value = false
            val exitLocked = readExitLocked()
            if (SidecarLock.mayPin(exitLocked)) {
                pinSkipped.value = false
                startPin()
            } else {
                // Pinning would end in Android locking the tablet: the app never does that.
                pinSkipped.value = true
                Log.i(LOCK_TAG, "locked without pinning: lock_to_app_exit_locked=${exitLocked ?: "unset/unreadable"}")
            }
            SamsungSystemKeys.describeOnce()?.let { Log.i(LOCK_TAG, "Samsung key methods: $it") }
            SamsungSystemKeys.request(this, true)
        } else {
            // The setting is read now, not remembered: Android reads it when the pin ends.
            val exitLocked = readExitLocked()
            when (SidecarLock.unpin(isLockTaskOn(), exitLocked)) {
                SidecarLock.Unpin.NONE -> Unit
                SidecarLock.Unpin.END -> runCatching { stopLockTask() }
                    .onFailure { Log.i(LOCK_TAG, "stopLockTask failed: $it") }
                SidecarLock.Unpin.LEAVE -> {
                    // Ending the pin would make Android lock the tablet: the app never does that.
                    leftPinned.value = true
                    Log.i(LOCK_TAG, "let go, pin left on: lock_to_app_exit_locked=${exitLocked ?: "unset/unreadable"}")
                    Toast.makeText(this, SidecarLock.UNPIN_HINT, Toast.LENGTH_LONG).show()
                }
            }
            SamsungSystemKeys.request(this, false)
            showRawKeyboard(false)
            Log.i(LOCK_TAG, "unlocked ($why)")
        }
        refreshPinned()
        lifecycleScope.launch {
            // The pinning prompt answers later.
            delay(1500)
            refreshPinned()
        }
    }

    /** The person ends it, here or from its notification. */
    private fun disconnect() {
        letGo("closed")
        client?.close()
        casRenderer?.stop()
        casRenderer = null
        finish()
    }

    private fun roadOf(host: String): Road = when {
        host == SidecarTargets.USB_HOST -> Road.CABLE
        host == SidecarRelay.HOST -> Road.RELAY
        SidecarHosts.isTailscale(host) -> Road.TAILNET
        else -> Road.WIFI
    }

    /** Lets go when the session ends while locked (closed, PC gone, `sidecar_stop`, finishing). */
    private fun letGo(why: String) {
        if (locked.value) setLocked(false, why)
    }

    /** A recreated screen keeps its lock; a screen opened over a pinned task adopts it (see [SidecarLock.lockedOnCreate]). */
    private fun restoreLock(saved: Bundle?) {
        val wasLocked = saved?.takeIf { it.containsKey(STATE_LOCKED) }?.getBoolean(STATE_LOCKED)
        val pinnedNow = isLockTaskOn()
        pinned.value = pinnedNow
        if (!SidecarLock.lockedOnCreate(wasLocked, pinnedNow)) return
        locked.value = true
        lockBack.isEnabled = true
        pinSkipped.value = saved?.getBoolean(STATE_PIN_SKIPPED) ?: false
        Log.i(LOCK_TAG, "created locked (saved=$wasLocked, pinned=$pinnedNow)")
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(STATE_ASKED, sessionOf)
        outState.putBoolean(STATE_LOCKED, locked.value)
        outState.putBoolean(STATE_PIN_SKIPPED, pinSkipped.value)
    }

    private fun startPin() {
        val pin = runCatching { startLockTask() }.exceptionOrNull()
        Log.i(LOCK_TAG, "locked; startLockTask ${pin?.let { "failed: $it" } ?: "asked"}")
    }

    /** "Ask for PIN before unpinning" (`lock_to_app_exit_locked`); null when unset or not readable. */
    private fun readExitLocked(): String? =
        runCatching { android.provider.Settings.Secure.getString(contentResolver, "lock_to_app_exit_locked") }
            .onFailure { Log.i(LOCK_TAG, "lock_to_app_exit_locked not readable: $it") }
            .getOrNull()

    private fun isLockTaskOn(): Boolean =
        (getSystemService(ACTIVITY_SERVICE) as ActivityManager).lockTaskModeState != ActivityManager.LOCK_TASK_MODE_NONE

    private fun refreshPinned() {
        val now = isLockTaskOn()
        if (pinned.value != now) Log.i(LOCK_TAG, "pinned=$now")
        pinned.value = now
    }

    /** Opens the Android keyboard straight to the PC, or closes it if it is up; returns whether it is up now. */
    private fun toggleRawKeyboard(): Boolean {
        // Asked of the window, not remembered: the keyboard may have closed itself.
        val up = ViewCompat.getRootWindowInsets(window.decorView)?.isVisible(WindowInsetsCompat.Type.ime()) == true
        showRawKeyboard(!up)
        return !up
    }

    private fun showRawKeyboard(show: Boolean) {
        val view = videoContainerView?.imeView ?: return
        val imm = getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager
        if (show) {
            view.requestFocus()
            imm.showSoftInput(view, 0)
        } else {
            imm.hideSoftInputFromWindow(view.windowToken, 0)
            view.clearFocus()
        }
    }

    /** True from the second time on: the hint on how to let go shows once. */
    private fun lockHintSeen(): Boolean = hintSeen("hint_seen")

    /** True from the second time on for the hint [key]. */
    private fun hintSeen(key: String): Boolean {
        val prefs = getSharedPreferences("sidecar_lock", MODE_PRIVATE)
        val seen = prefs.getBoolean(key, false)
        if (!seen) prefs.edit().putBoolean(key, true).apply()
        return seen
    }

    /**
     * The pen hovering is taken here, before the views: Compose doesn't reliably hand hover to an
     * Android view inside it, and a pen whose hover never arrives shows up on the desktop only
     * when it touches, then stays near forever. Touches go the usual way, to the view.
     */
    override fun dispatchGenericMotionEvent(ev: MotionEvent): Boolean {
        val view = videoContainerView
        if (view != null && ::inputController.isInitialized && inputController.isStylusHover(ev)) {
            val x = ev.x.toInt()
            val y = ev.y.toInt()
            if (!streamConnected || penHoverBlockers.values.any { it.contains(x, y) }) {
                // Over the sidebar, the keyboard bar or the screen of a failed connection the pen
                // hovers the app, not the desktop: there it went away.
                inputController.penLeft()
                return super.dispatchGenericMotionEvent(ev)
            }
            val at = IntArray(2)
            view.getLocationInWindow(at)
            val local = MotionEvent.obtain(ev)
            local.offsetLocation(-at[0].toFloat(), -at[1].toFloat())
            try {
                inputController.onHoverEvent(local)
            } finally {
                local.recycle()
            }
            return true
        }
        return super.dispatchGenericMotionEvent(ev)
    }

    /**
     * "Abrir" on an offer, with this screen already the top one, maybe left behind with a session
     * long over: a new one takes its place. Any other intent leaves what is here alone, and so
     * does an offer that is no more.
     */
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        val asked = intent.getIntExtra(SidecarAsk.EXTRA_ASK, 0)
        if (asked == 0) return
        if (!(application as LumeApp).sidecarAsk.isOpen(asked)) return SidecarAsk.tellOver(this)
        // In place: a screen on its way out may not be let open another.
        setIntent(intent)
        recreate()
    }

    override fun onStop() {
        // Home, recents, the screen off: the pen doesn't stay near on the desktop meanwhile,
        // and Samsung gets its system keys back until the Sidecar is in front again.
        if (::inputController.isInitialized) inputController.release()
        if (locked.value) SamsungSystemKeys.request(this, false)
        super.onStop()
    }

    override fun onDestroy() {
        // Leaving for good (not a recreation): let go first, so no pin outlives the Sidecar unasked.
        if (isFinishing) letGo("finishing")
        if (::inputController.isInitialized) inputController.release()
        if (current === this) {
            current = null
            (application as LumeApp).inUse.sidecar(null)
        }
        client?.close()
        client = null
        casRenderer?.stop()
        casRenderer = null
        super.onDestroy()
    }

    private fun enterImmersiveMode() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        controller.hide(WindowInsetsCompat.Type.systemBars())
        controller.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    }

    /** The stream size for [longEdge] (0 = native) on this panel (see [SidecarResolution.size]). */
    private fun computeStreamResolution(longEdge: Int): Pair<Int, Int> {
        // True full physical display bounds (never clipped by status/nav bar insets), in landscape
        // to match `sensorLandscape`.
        val bounds = windowManager.maximumWindowMetrics.bounds
        return SidecarResolution.size(
            maxOf(bounds.width(), bounds.height()),
            minOf(bounds.width(), bounds.height()),
            longEdge
        )
    }

    private fun physLongEdge(): Int {
        val bounds = windowManager.maximumWindowMetrics.bounds
        return maxOf(bounds.width(), bounds.height())
    }

    /** The size the user picked last on this tablet; 1920 on the long edge until then. */
    private fun chosenLongEdge(): Int =
        getSharedPreferences(RES_PREFS, MODE_PRIVATE).getInt(RES_LONG_EDGE, SidecarResolution.DEFAULT_LONG_EDGE)

    /** Only for the paired desktop: one that brought its own token is not met there. */
    private fun relay(): SidecarRelay? {
        if (intent.hasExtra(EXTRA_TOKEN)) return null
        val app = application as LumeApp
        val cfg = app.settings.load()
        if (cfg.relayWssUrl.isBlank() || cfg.token.isBlank()) return null
        return SidecarRelay(
            url = cfg.relayWssUrl,
            token = cfg.token,
            deviceId = cfg.deviceId,
            key = { PairRecord.of(this).forUse(PairFormat.Use.SIDECAR) },
            ask = { app.connectionManager.publishBus(SidecarHosts.load(this)?.from, SidecarRelay.TOPIC, it) },
        )
    }

    /** The session to open, or why not (see [SidecarTargets.plan]). */
    private fun extractParams(intent: Intent): Any {
        val app = application as LumeApp
        val cfg = app.settings.load()
        val dm = resources.displayMetrics
        // Without a size in the intent, the one picked last on this tablet.
        val (defaultW, defaultH) = computeStreamResolution(chosenLongEdge())
        val defaultFps = 60

        val asked = intent.getStringArrayListExtra(EXTRA_HOST_IPS)
        val askedPort = if (intent.hasExtra(EXTRA_PORT)) intent.getIntExtra(EXTRA_PORT, 0) else null
        val plan = SidecarTargets.plan(
            givenToken = intent.getStringExtra(EXTRA_TOKEN),
            storedToken = cfg.token,
            askedHosts = asked,
            askedPort = askedPort,
            pairedUrl = cfg.tailscaleWsUrl,
            announced = SidecarHosts.load(this)
        )
        // Cable, Wi-Fi or either, as chosen last (SidecarTransport): SidecarClient filters by it.
        SidecarTransport.load(this)
        val go = when (plan) {
            is SidecarTargets.Plan.Go -> plan
            is SidecarTargets.Plan.Refuse -> {
                Log.w("SidecarActivity", "Sidecar refused: ${plan.reason}")
                return plan
            }
        }

        return SidecarConnectParams(
            hostIps = go.hosts,
            port = go.port,
            token = go.token,
            deviceId = cfg.deviceId,
            deviceName = cfg.deviceName,
            width = intent.getIntExtra(EXTRA_WIDTH, defaultW),
            height = intent.getIntExtra(EXTRA_HEIGHT, defaultH),
            fps = intent.getIntExtra(EXTRA_FPS, defaultFps),
            dpi = dm.densityDpi,
            bitrateKbps = intent.getIntExtra(EXTRA_BITRATE_KBPS, 12_000),
            mode = intent.getStringExtra(EXTRA_MODE) ?: "extend",
            placement = intent.getStringExtra(EXTRA_PLACEMENT) ?: "right",
            preferredCodecs = when (intent.getStringExtra(EXTRA_CODEC)?.lowercase()) {
                "h264", "avc" -> listOf("h264", "hevc")
                else -> listOf("hevc", "h264")
            }
        )
    }

    companion object {
        /** The one with the session. Main thread only. */
        private var current: SidecarActivity? = null

        fun end() {
            current?.disconnect()
        }

        private const val LOCK_TAG = "SidecarLock"
        private const val STATE_ASKED = "sidecar_asked"
        private const val STATE_LOCKED = "sidecar_locked"
        private const val STATE_PIN_SKIPPED = "sidecar_pin_skipped"
        private const val RES_PREFS = "sidecar_resolution"
        private const val RES_LONG_EDGE = "long_edge"
        const val EXTRA_HOST_IPS = "host_ips"
        const val EXTRA_PORT = "port"
        const val EXTRA_TOKEN = "token"
        const val EXTRA_MODE = "mode"
        const val EXTRA_PLACEMENT = "placement"
        const val EXTRA_WIDTH = "width"
        const val EXTRA_HEIGHT = "height"
        const val EXTRA_FPS = "fps"
        const val EXTRA_BITRATE_KBPS = "bitrate_kbps"
        const val EXTRA_CODEC = "codec"

        fun extractHostFromUrl(wsUrl: String): String? = SidecarTargets.hostOfUrl(wsUrl)

        fun intent(
            context: Context,
            hostIps: List<String>? = null,
            port: Int? = null,
            token: String? = null,
            mode: String = "extend",
            placement: String = "right",
            width: Int? = null,
            height: Int? = null,
            fps: Int? = null,
            bitrateKbps: Int = 20_000
        ): Intent = Intent(context, SidecarActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            if (hostIps != null) putStringArrayListExtra(EXTRA_HOST_IPS, ArrayList(hostIps))
            if (port != null) putExtra(EXTRA_PORT, port)
            if (!token.isNullOrBlank()) putExtra(EXTRA_TOKEN, token)
            putExtra(EXTRA_MODE, mode)
            putExtra(EXTRA_PLACEMENT, placement)
            if (width != null && width > 0) putExtra(EXTRA_WIDTH, width)
            if (height != null && height > 0) putExtra(EXTRA_HEIGHT, height)
            if (fps != null && fps > 0) putExtra(EXTRA_FPS, fps)
            putExtra(EXTRA_BITRATE_KBPS, bitrateKbps)
        }

        fun launch(context: Context, mode: String = "extend", placement: String = "right") {
            context.startActivity(intent(context, mode = mode, placement = placement))
        }
    }
}

/**
 * Custom FrameLayout hosting an aspect-fitted `SurfaceView` that forwards all
 * touch and S-Pen hover events directly to `SidecarInputController`.
 */
private class SidecarSurfaceView(
    context: Context,
    private val inputController: SidecarInputController,
    private val onSurfaceReady: (android.view.Surface, Int, Int) -> Unit,
    private val onViewportChanged: (Int, Int) -> Unit,
    onImeText: (String) -> Unit,
    onImeBackspaces: (Int) -> Unit
) : FrameLayout(context) {

    private val surfaceView = SurfaceView(context)
    private var edgesLocked = false

    /** Where the Android keyboard types while locked (see [SidecarImeView]). */
    val imeView = SidecarImeView(context, onImeText, onImeBackspaces)
    private var videoW = 16
    private var videoH = 9
    private var started = false

    init {
        setBackgroundColor(AndroidColor.BLACK)
        addView(surfaceView, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        addView(imeView, LayoutParams(1, 1))
        surfaceView.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) {}

            override fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int) {
                updateVideoRect()
                if (!started && w > 0 && h > 0) {
                    started = true
                    onSurfaceReady(holder.surface, w, h)
                } else if (w > 0 && h > 0) {
                    onViewportChanged(w, h)
                }
            }

            override fun surfaceDestroyed(holder: SurfaceHolder) {}
        })
    }

    fun setVideoAspect(w: Int, h: Int) {
        if (w <= 0 || h <= 0) return
        if (videoW == w && videoH == h) return
        videoW = w
        videoH = h
        requestLayout()
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        val pw = (right - left).coerceAtLeast(1)
        val ph = (bottom - top).coerceAtLeast(1)
        val videoAspect = videoW.toFloat() / videoH.toFloat()
        val viewAspect = pw.toFloat() / ph.toFloat()

        val targetW: Int
        val targetH: Int
        if (viewAspect > videoAspect) {
            targetH = ph
            targetW = (ph * videoAspect).toInt().coerceAtLeast(1)
        } else {
            targetW = pw
            targetH = (pw / videoAspect).toInt().coerceAtLeast(1)
        }
        val l = (pw - targetW) / 2
        val t = (ph - targetH) / 2
        surfaceView.layout(l, t, l + targetW, t + targetH)
        imeView.layout(0, 0, 1, 1)
        inputController.videoRect = RectF(l.toFloat(), t.toFloat(), (l + targetW).toFloat(), (t + targetH).toFloat())
        applyEdgeExclusion()
    }

    fun setEdgesLocked(on: Boolean) {
        edgesLocked = on
        applyEdgeExclusion()
    }

    /** Locked, the side edges are a touch for the PC instead of Android's back gesture. */
    private fun applyEdgeExclusion() {
        val bands = SidecarLock.edgeBands(width, height, resources.displayMetrics.density, edgesLocked)
        systemGestureExclusionRects = bands.map { android.graphics.Rect(it.left, it.top, it.right, it.bottom) }
    }

    private fun updateVideoRect() {
        inputController.videoRect = RectF(
            surfaceView.left.toFloat(),
            surfaceView.top.toFloat(),
            surfaceView.right.toFloat(),
            surfaceView.bottom.toFloat()
        )
    }

    override fun onHoverEvent(event: MotionEvent): Boolean {
        return inputController.onHoverEvent(event) || super.onHoverEvent(event)
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        return inputController.onTouchEvent(event)
    }
}

/**
 * A control of the app over the desktop: a pen hovering it hovers the app, not the desktop (see
 * `SidecarActivity.dispatchGenericMotionEvent`). Reports where it is, and that it went.
 */
private fun Modifier.penHoverBlocker(
    key: String,
    report: (String, android.graphics.Rect?) -> Unit
): Modifier = composed {
    DisposableEffect(key) { onDispose { report(key, null) } }
    onGloballyPositioned { coords ->
        val b = coords.boundsInWindow()
        report(key, android.graphics.Rect(b.left.toInt(), b.top.toInt(), b.right.toInt(), b.bottom.toInt()))
    }
}

@Composable
private fun SidecarScreen(
    client: SidecarClient,
    inputController: SidecarInputController,
    onSurfaceReady: (android.view.Surface, Int, Int) -> Unit,
    onViewportChanged: (Int, Int) -> Unit,
    onVideoSizeChanged: (Int, Int) -> Unit,
    onToggleCas: (Int) -> Unit,
    resolutionLabel: String,
    onCycleResolution: () -> String,
    onDisconnect: () -> Unit,
    onRegisterSurfaceView: (SidecarSurfaceView) -> Unit,
    locked: MutableState<Boolean>,
    pinned: MutableState<Boolean>,
    onLock: (Boolean) -> Unit,
    pinSkipped: MutableState<Boolean>,
    leftPinned: MutableState<Boolean>,
    pinHintSeen: () -> Boolean,
    onRawKeyboard: () -> Boolean,
    lockHintSeen: () -> Boolean,
    onConnectedChanged: (Boolean) -> Unit,
    onHoverBlocker: (String, android.graphics.Rect?) -> Unit
) {
    val stats by client.stats.collectAsState()
    val isLocked by locked
    val isPinned by pinned
    var rawKeyboard by remember { mutableStateOf(false) }
    var lockHint by remember { mutableStateOf(false) }
    var pinHint by remember { mutableStateOf(false) }
    LaunchedEffect(stats.connected) { onConnectedChanged(stats.connected) }
    val isLeftPinned by leftPinned
    LaunchedEffect(isLocked) {
        // However it was let go (held, closed, PC gone), the locked-only bits go with it.
        if (!isLocked) {
            rawKeyboard = false
            lockHint = false
            pinHint = false
        }
    }
    var sidebarOpen by remember { mutableStateOf(false) }
    var showHud by remember { mutableStateOf(true) }
    var casLevel by remember { mutableStateOf(0) } // 0=Direct HWC (lowest latency), 1=CAS Med, 2=CAS Hi
    var showKeyboardBar by remember { mutableStateOf(false) }
    var textDraft by remember { mutableStateOf("") }
    var inputMode by remember { mutableStateOf(SidecarInputMode.NATIVE_TOUCH) }

    // 0 = off, 1 = locked (held on host)
    val modHeld = remember {
        mutableStateMapOf(
            EvdevKey.KEY_LEFTCTRL to false,
            EvdevKey.KEY_LEFTALT to false,
            EvdevKey.KEY_LEFTMETA to false,
            EvdevKey.KEY_LEFTSHIFT to false
        )
    }

    fun toggleModifier(evdev: Int) {
        val next = !(modHeld[evdev] ?: false)
        modHeld[evdev] = next
        client.sendKey(evdev, pressed = next)
    }

    fun tapKey(evdev: Int) {
        client.sendKey(evdev, pressed = true)
        client.sendKey(evdev, pressed = false)
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
    ) {
        // 1. Hardware-decoded video surface + AMD CAS GPU upscaler + touch/stylus collector
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                SidecarSurfaceView(
                    ctx, inputController, onSurfaceReady, onViewportChanged,
                    onImeText = { client.sendText(it) },
                    onImeBackspaces = { n -> repeat(n) { tapKey(EvdevKey.KEY_BACKSPACE) } }
                ).also {
                    onRegisterSurfaceView(it)
                }
            },
            update = { view ->
                if (stats.videoWidth > 0 && stats.videoHeight > 0) {
                    view.setVideoAspect(stats.videoWidth, stats.videoHeight)
                    onVideoSizeChanged(stats.videoWidth, stats.videoHeight)
                }
            }
        )

        // 2. Connecting / Error backdrop
        if (!stats.connected) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color.Black.copy(alpha = 0.78f)),
                contentAlignment = Alignment.Center
            ) {
                Column(
                    modifier = Modifier
                        .clip(RoundedCornerShape(22.dp))
                        .background(Color(0xE614161B))
                        .border(0.8.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(22.dp))
                        .padding(horizontal = 26.dp, vertical = 22.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Text(
                        "Lume Sidecar",
                        color = Color.White,
                        fontSize = 19.sp,
                        fontWeight = FontWeight.SemiBold
                    )
                    Text(
                        stats.error ?: stats.statusText,
                        color = if (stats.error != null) Color(0xFFFF6B6B) else Color(0xFFA9B2C0),
                        fontSize = 13.sp
                    )
                    Spacer(Modifier.height(4.dp))
                    Box(
                        modifier = Modifier
                            .clip(CircleShape)
                            .background(Color.White.copy(alpha = 0.12f))
                            .clickable(onClick = onDisconnect)
                            .padding(horizontal = 18.dp, vertical = 8.dp)
                    ) {
                        Text("Fechar", color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }
        }

        // 3. Compact Performance HUD (top-center pill, inspired by Moonlight/Artemis)
        if (stats.connected && showHud) {
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 10.dp)
                    .clip(CircleShape)
                    .background(Color(0xB80E1014))
                    .border(0.6.dp, Color.White.copy(alpha = 0.14f), CircleShape)
                    .padding(horizontal = 12.dp, vertical = 5.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                val hud = buildString {
                    append(stats.transportLabel)
                    append(" • ")
                    append(stats.codec)
                    append(" ")
                    append("${stats.videoWidth}×${stats.videoHeight}")
                    append(" • ")
                    append("${stats.fps.toInt()} fps")
                    append(" • ")
                    append(String.format("%.1f Mbps", stats.bitrateMbps))
                    append(" • ")
                    append(String.format("%.1f ms dec", stats.decodeMs))
                    if (stats.rttMs > 0f) {
                        append(" • ")
                        append(String.format("%.1f ms rtt", stats.rttMs))
                    }
                }
                Text(
                    hud,
                    color = Color(0xFFDDE4EE),
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace
                )
            }
        }

        // 4. Retractable edge handle (left edge, Apple Sidecar style)
        if (!sidebarOpen) {
            Box(
                modifier = Modifier
                    .align(Alignment.CenterStart)
                    .padding(start = 6.dp)
                    .width(10.dp)
                    .height(64.dp)
                    .clip(CircleShape)
                    .background(Color.White.copy(alpha = 0.28f))
                    .border(0.5.dp, Color.White.copy(alpha = 0.45f), CircleShape)
                    .penHoverBlocker("handle", onHoverBlocker)
                    .clickable { sidebarOpen = true }
            )
        }

        // 5. Apple Sidecar-inspired Glassmorphic Sidebar
        AnimatedVisibility(
            visible = sidebarOpen,
            modifier = Modifier
                .align(Alignment.CenterStart)
                .padding(start = 10.dp),
            enter = slideInHorizontally(initialOffsetX = { -it }) + fadeIn(),
            exit = slideOutHorizontally(targetOffsetX = { -it }) + fadeOut()
        ) {
            Column(
                modifier = Modifier
                    .penHoverBlocker("sidebar", onHoverBlocker)
                    .width(66.dp)
                    .clip(RoundedCornerShape(22.dp))
                    .background(Color(0xDD111419))
                    .border(0.7.dp, Color.White.copy(alpha = 0.18f), RoundedCornerShape(22.dp))
                    .padding(vertical = 10.dp, horizontal = 6.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(7.dp)
            ) {
                // Collapse handle
                Box(
                    modifier = Modifier
                        .width(26.dp)
                        .height(4.dp)
                        .clip(CircleShape)
                        .background(Color.White.copy(alpha = 0.35f))
                        .clickable { sidebarOpen = false }
                )

                // Input mode cycler: Touch -> Trackpad -> Mouse
                val modeIcon = when (inputMode) {
                    SidecarInputMode.NATIVE_TOUCH -> Icons.Outlined.TouchApp
                    SidecarInputMode.TRACKPAD -> Icons.Outlined.AspectRatio
                    SidecarInputMode.DIRECT_MOUSE -> Icons.Outlined.Mouse
                }
                SidebarIconButton(
                    icon = modeIcon,
                    label = inputMode.label,
                    active = true
                ) {
                    val values = SidecarInputMode.entries
                    val next = values[(inputMode.ordinal + 1) % values.size]
                    inputMode = next
                    inputController.mode = next
                }

                // "Prender no Sidecar": on with a tap, off only by holding the lock button.
                SidebarIconButton(
                    icon = if (isLocked) Icons.Outlined.Lock else Icons.Outlined.LockOpen,
                    label = if (isLocked) "Preso" else "Prender",
                    active = isLocked
                ) {
                    if (!isLocked) {
                        // The old text bar types into Android: closed, the keys go to the PC.
                        showKeyboardBar = false
                        textDraft = ""
                        onLock(true)
                        // The screen is the PC's now: the side edges too.
                        sidebarOpen = false
                        lockHint = !lockHintSeen()
                        pinHint = pinSkipped.value && !pinHintSeen()
                    } else {
                        lockHint = true
                    }
                }

                // Sticky modifiers (Apple Sidecar style)
                SidebarTextButton("Ctrl", modHeld[EvdevKey.KEY_LEFTCTRL] == true) {
                    toggleModifier(EvdevKey.KEY_LEFTCTRL)
                }
                SidebarTextButton("Alt", modHeld[EvdevKey.KEY_LEFTALT] == true) {
                    toggleModifier(EvdevKey.KEY_LEFTALT)
                }
                SidebarTextButton("Sup", modHeld[EvdevKey.KEY_LEFTMETA] == true) {
                    toggleModifier(EvdevKey.KEY_LEFTMETA)
                }
                SidebarTextButton("Shf", modHeld[EvdevKey.KEY_LEFTSHIFT] == true) {
                    toggleModifier(EvdevKey.KEY_LEFTSHIFT)
                }

                // Quick actions
                SidebarTextButton("Esc", false) { tapKey(EvdevKey.KEY_ESC) }
                SidebarIconButton(Icons.AutoMirrored.Outlined.Undo, "Undo", false) {
                    client.sendKey(EvdevKey.KEY_LEFTCTRL, true)
                    tapKey(EvdevKey.KEY_Z)
                    client.sendKey(EvdevKey.KEY_LEFTCTRL, false)
                }
                SidebarIconButton(Icons.Outlined.Keyboard, "Tecl", showKeyboardBar || rawKeyboard) {
                    if (isLocked) {
                        // Locked, the Android keyboard types straight into the PC.
                        rawKeyboard = onRawKeyboard()
                    } else {
                        showKeyboardBar = !showKeyboardBar
                    }
                }
                // The stream size: native, 1920 or 1280 on the long edge (sharper, same desktop area).
                var resLabel by remember { mutableStateOf(resolutionLabel) }
                SidebarTextButton(resLabel, false) {
                    resLabel = onCycleResolution()
                }
                val casLabel = when (casLevel) {
                    1 -> "CAS M"
                    2 -> "CAS H"
                    else -> "CAS -"
                }
                SidebarTextButton(casLabel, casLevel > 0) {
                    casLevel = (casLevel + 1) % 3
                    onToggleCas(casLevel)
                }
                SidebarIconButton(Icons.Outlined.Speed, "HUD", showHud) {
                    showHud = !showHud
                }
                SidebarIconButton(
                    icon = Icons.Outlined.Close,
                    label = "Sair",
                    active = false,
                    tint = Color(0xFFFF6B6B)
                ) {
                    // Locked, leaving is the lock button's job too.
                    if (isLocked) lockHint = true else onDisconnect()
                }
            }
        }

        // 6. Soft Keyboard UTF-8 Commit Bar (works with Portuguese accents & emoji)
        if (showKeyboardBar) {
            Row(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .penHoverBlocker("keyboard", onHoverBlocker)
                    .fillMaxWidth()
                    .background(Color(0xEB101318))
                    .border(0.6.dp, Color.White.copy(alpha = 0.14f))
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                OutlinedTextField(
                    value = textDraft,
                    onValueChange = { textDraft = it },
                    modifier = Modifier.weight(1f),
                    singleLine = true,
                    placeholder = { Text("Digite texto para enviar ao desktop...", color = Color(0xFF8C96A6), fontSize = 13.sp) },
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                    keyboardActions = KeyboardActions(
                        onSend = {
                            if (textDraft.isNotEmpty()) {
                                client.sendText(textDraft)
                                textDraft = ""
                            } else {
                                tapKey(EvdevKey.KEY_ENTER)
                            }
                        }
                    ),
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedTextColor = Color.White,
                        unfocusedTextColor = Color.White,
                        focusedBorderColor = Color(0xFF4C8DFF),
                        unfocusedBorderColor = Color.White.copy(alpha = 0.2f)
                    )
                )
                SidebarTextButton("Enter", false) {
                    if (textDraft.isNotEmpty()) {
                        client.sendText(textDraft)
                        textDraft = ""
                    }
                    tapKey(EvdevKey.KEY_ENTER)
                }
                SidebarTextButton("⌫", false) { tapKey(EvdevKey.KEY_BACKSPACE) }
                SidebarTextButton("×", false) { showKeyboardBar = false }
            }
        }

        // 7. Locked: the only way back to Android is holding this button.
        if (isLocked) {
            LockButton(
                pinned = isPinned,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(top = 10.dp, end = 12.dp)
                    .penHoverBlocker("lock", onHoverBlocker),
                onLetGo = {
                    rawKeyboard = false
                    lockHint = false
                    onLock(false)
                }
            )
        }
        if (!isLocked && isLeftPinned) {
            LaunchedEffect(Unit) {
                delay(10_000)
                leftPinned.value = false
            }
            Text(
                SidecarLock.UNPIN_HINT,
                color = Color.White,
                fontSize = 13.sp,
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 44.dp, start = 80.dp, end = 80.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color(0xE6202634))
                    .border(0.6.dp, Color.White.copy(alpha = 0.18f), RoundedCornerShape(14.dp))
                    .padding(horizontal = 16.dp, vertical = 10.dp)
            )
        }
        if (isLocked && pinHint && !lockHint) {
            LaunchedEffect(Unit) {
                delay(10_000)
                pinHint = false
            }
            Text(
                SidecarLock.PIN_HINT,
                color = Color.White,
                fontSize = 13.sp,
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 44.dp, start = 80.dp, end = 80.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color(0xE6202634))
                    .border(0.6.dp, Color.White.copy(alpha = 0.18f), RoundedCornerShape(14.dp))
                    .padding(horizontal = 16.dp, vertical = 10.dp)
            )
        }
        if (isLocked && lockHint) {
            LaunchedEffect(Unit) {
                delay(10_000)
                lockHint = false
                pinHint = false
            }
            Text(
                "Preso no Sidecar: gestos e teclas vão para o PC. " +
                    "Para voltar ao Android, segure o cadeado por 1,5 s." +
                    if (pinHint) "\n" + SidecarLock.PIN_HINT else "",
                color = Color.White,
                fontSize = 13.sp,
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 44.dp, start = 80.dp, end = 80.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color(0xE6202634))
                    .border(0.6.dp, Color.White.copy(alpha = 0.18f), RoundedCornerShape(14.dp))
                    .padding(horizontal = 16.dp, vertical = 10.dp)
            )
        }
    }
}

/** The lock, held for [SidecarLock.UNLOCK_HOLD_MS] to let go; the ring fills while it is held. */
@Composable
private fun LockButton(pinned: Boolean, modifier: Modifier, onLetGo: () -> Unit) {
    var progress by remember { mutableStateOf(0f) }
    Box(
        modifier = modifier
            .size(44.dp)
            .clip(CircleShape)
            .background(Color(0xCC111419))
            .border(0.7.dp, Color.White.copy(alpha = if (pinned) 0.45f else 0.25f), CircleShape)
            .pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    val hold = SidecarLock.Hold()
                    hold.down(SystemClock.uptimeMillis())
                    while (true) {
                        val ev = withTimeoutOrNull(16) { awaitPointerEvent() }
                        val now = SystemClock.uptimeMillis()
                        progress = hold.progress(now)
                        if (hold.letsGo(now)) {
                            onLetGo()
                            break
                        }
                        if (ev != null && ev.changes.none { it.pressed }) break
                    }
                    progress = 0f
                }
            },
        contentAlignment = Alignment.Center
    ) {
        if (progress > 0f) {
            CircularProgressIndicator(
                progress = { progress },
                modifier = Modifier.size(40.dp),
                color = Color(0xFF4C8DFF),
                strokeWidth = 3.dp
            )
        }
        Icon(Icons.Outlined.Lock, contentDescription = "Segure para soltar", tint = Color.White, modifier = Modifier.size(20.dp))
    }
}

@Composable
private fun SidebarTextButton(
    label: String,
    active: Boolean,
    onClick: () -> Unit
) {
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(if (active) Color(0xFF3378FF) else Color.White.copy(alpha = 0.08f))
            .clickable(onClick = onClick)
            .padding(vertical = 8.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            label,
            color = Color.White,
            fontSize = 11.5.sp,
            fontWeight = if (active) FontWeight.Bold else FontWeight.Medium
        )
    }
}

@Composable
private fun SidebarIconButton(
    icon: ImageVector,
    label: String,
    active: Boolean,
    tint: Color = Color.White,
    onClick: () -> Unit
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(if (active) Color(0x443378FF) else Color.White.copy(alpha = 0.07f))
            .clickable(onClick = onClick)
            .padding(vertical = 6.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(2.dp)
    ) {
        Icon(icon, contentDescription = label, tint = tint, modifier = Modifier.size(18.dp))
        Text(label, color = tint.copy(alpha = 0.9f), fontSize = 9.5.sp, maxLines = 1)
    }
}
