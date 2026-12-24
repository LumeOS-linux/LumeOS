package com.lume.connect.connection

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.BitmapFactory
import android.os.SystemClock
import android.util.Base64
import android.util.Log
import android.widget.Toast
import androidx.core.content.FileProvider
import com.lume.connect.sidecar.SidecarTargets
import com.lume.connect.LumeApp
import com.lume.connect.exec.SealedExec
import com.lume.connect.exec.SealedRequests
import com.lume.connect.pair.PairFormat
import com.lume.connect.pair.PairProvider
import com.lume.connect.pair.PairRecord
import com.lume.connect.pair.Standing
import com.lume.connect.remote.UniversalHosts
import com.lume.connect.remote.UniversalLink
import com.lume.connect.shizuku.ClipLimits
import com.lume.connect.shizuku.ILumeClipboardCallback
import com.lume.connect.shizuku.LocalClip
import com.lume.connect.shizuku.RemoteClip
import com.lume.connect.shizuku.ShizukuManager
import com.lume.connect.sidecar.SidecarActivity
import com.lume.connect.sidecar.SidecarHosts
import com.lume.connect.sidecar.SidecarProtocol
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit

data class OnlinePeer(
    val deviceId: String,
    val name: String,
    val role: String
)

data class ClipLogItem(
    val direction: String,
    val peer: String,
    val preview: String,
    val secret: Boolean,
    val ts: Long = System.currentTimeMillis()
)

data class ConnectionUiState(
    val connected: Boolean = false,
    val statusLabel: String = "Desconectado",
    val transport: String = "none",
    val onlineDevices: List<OnlinePeer> = emptyList(),
    val headsetWith: String = "",
    val lastError: String? = null
)

data class IncomingBusEvent(
    val fromDevice: String,
    val topic: String,
    val payloadJson: String
)

class LumeConnectionManager(
    private val context: Context,
    private val settings: LumeSettings,
    private val shizuku: ShizukuManager,
    private val universal: UniversalLink
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val okHttp = OkHttpClient.Builder()
        .connectTimeout(6, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .pingInterval(25, TimeUnit.SECONDS)
        .build()

    private val _connectionState = MutableStateFlow(ConnectionUiState())
    val connectionState: StateFlow<ConnectionUiState> = _connectionState.asStateFlow()

    private val _clipHistory = MutableStateFlow<List<ClipLogItem>>(emptyList())
    val clipHistory: StateFlow<List<ClipLogItem>> = _clipHistory.asStateFlow()

    private val _busEvents = MutableSharedFlow<IncomingBusEvent>(extraBufferCapacity = 64)
    val busEvents: SharedFlow<IncomingBusEvent> = _busEvents.asSharedFlow()

    private val _sidecarStopEvents = MutableSharedFlow<String>(extraBufferCapacity = 8)
    val sidecarStopEvents: SharedFlow<String> = _sidecarStopEvents.asSharedFlow()

    @Volatile
    private var activeSocket: WebSocket? = null

    private var loopJob: Job? = null

    /** What the computer asks with the pair's key: the only commands taken once there is one. */
    private val sealedExec = SealedExec.of { shizuku.ensureBound() }
    private val sealed = SealedRequests(
        me = { settings.load().deviceId },
        key = { PairRecord.of(context).forUse(PairFormat.Use.EXEC) },
        clock = SystemClock::elapsedRealtime,
        send = { to, payload ->
            sendRaw(JSONObject().put("t", "bus").put("to", to).put("topic", SealedRequests.TOPIC).put("payload", payload).toString())
        },
        run = { asked -> (context.applicationContext as LumeApp).routinesWire.answer(asked) ?: sealedExec.run(asked) },
    )

    private val pendingHeadset = ConcurrentHashMap<String, CompletableDeferred<String>>()

    private val clipboardCallback = object : ILumeClipboardCallback.Stub() {
        override fun onLocalTextClip(text: String, hash: String, secret: Boolean) {
            if (!settings.load().clipSyncEnabled) return
            // The service tells of a marked one by onLocalSecretClip; one of an older version, here.
            val msg = LocalClip.text(text, hash, secret) ?: return secretStays()
            if (sendRaw(msg.toString())) appendClipLog("out", "hub", text.take(80), false)
        }

        override fun onLocalSecretClip() {
            if (settings.load().clipSyncEnabled) secretStays()
        }

        override fun onLocalImageClip(uri: String, mime: String) {
            if (!settings.load().clipSyncEnabled) return
            scope.launch {
                val bytes = shizuku.readContentUri(uri).getOrNull() ?: return@launch
                if (bytes.isEmpty() || bytes.size > ClipLimits.MAX_IMAGE_BYTES) return@launch
                val hash = shaHex(bytes)
                val b64 = Base64.encodeToString(bytes, Base64.NO_WRAP)
                // A marked one comes by onLocalSecretClip.
                val clip = LocalClip.image(mime, b64, hash, secret = false) ?: return@launch
                val incoming = JSONObject()
                    .put("t", "clip_incoming")
                    .put("kind", "image")
                    .put("size", bytes.size)
                    .put("hash", hash)
                sendRaw(incoming.toString())
                if (sendRaw(clip.toString())) {
                    appendClipLog("out", "hub", "Imagem $mime (${bytes.size / 1024} KB)", false)
                }
            }
        }
    }

    fun start() {
        if (loopJob?.isActive == true) return
        scope.launch {
            shizuku.attachClipboardCallback(clipboardCallback)
        }
        loopJob = scope.launch {
            var backoffSec = 2L
            while (isActive) {
                val cfg = settings.load()
                if (cfg.token.isBlank()) {
                    _connectionState.value = ConnectionUiState(
                        connected = false,
                        statusLabel = "Ainda não pareado",
                        transport = "none"
                    )
                    delay(3_000)
                    continue
                }

                val candidates = buildEndpoints(cfg)
                if (candidates.isEmpty()) {
                    _connectionState.value = ConnectionUiState(
                        connected = false,
                        statusLabel = "Ainda não pareado",
                        transport = "none"
                    )
                    delay(3_000)
                    continue
                }

                var anyConnected = false
                for ((transport, url) in candidates) {
                    if (!isActive) break
                    _connectionState.value = _connectionState.value.copy(
                        connected = false,
                        statusLabel = "Conectando ($transport)…",
                        transport = transport,
                        lastError = null
                    )
                    val succeeded = runSingleSession(cfg, transport, url)
                    if (succeeded) {
                        anyConnected = true
                        backoffSec = 2L
                        break
                    }
                }

                if (!anyConnected) {
                    delay(backoffSec * 1_000L)
                    backoffSec = (backoffSec * 2).coerceAtMost(30L)
                } else {
                    delay(2_000L)
                }
            }
        }
    }

    fun restart() {
        universal.restart()
        activeSocket?.close(1000, "restarting")
        activeSocket = null
        loopJob?.cancel()
        loopJob = null
        start()
    }

    fun stop() {
        loopJob?.cancel()
        loopJob = null
        activeSocket?.close(1000, "stopped")
        activeSocket = null
        _connectionState.value = ConnectionUiState()
    }

    fun sendRaw(json: String): Boolean {
        val ws = activeSocket ?: return false
        return ws.send(json)
    }

    fun publishBus(targetDevice: String?, topic: String, payloadJson: String): Boolean {
        if (topic == SealedRequests.TOPIC) return false
        val payloadObj = runCatching { JSONObject(payloadJson) }.getOrNull()
        val msg = JSONObject()
            .put("t", "bus")
            .put("topic", topic)
            .put("payload", payloadObj ?: payloadJson)
        if (!targetDevice.isNullOrBlank()) {
            msg.put("to", targetDevice)
        }
        return sendRaw(msg.toString())
    }

    suspend fun switchHeadset(targetDevice: String): String {
        val rid = UUID.randomUUID().toString()
        val deferred = CompletableDeferred<String>()
        pendingHeadset[rid] = deferred
        val msg = JSONObject()
            .put("t", "headset_switch_req")
            .put("rid", rid)
            .put("target", targetDevice)
        if (!sendRaw(msg.toString())) {
            pendingHeadset.remove(rid)
            return JSONObject().put("ok", false).put("error", "offline").toString()
        }
        val res = withTimeoutOrNull(45_000L) { deferred.await() }
        pendingHeadset.remove(rid)
        return res ?: JSONObject().put("ok", false).put("error", "timeout").toString()
    }

    fun statusSnapshotJson(): String {
        val st = _connectionState.value
        val arr = JSONArray()
        for (p in st.onlineDevices) {
            arr.put(
                JSONObject()
                    .put("device_id", p.deviceId)
                    .put("name", p.name)
                    .put("role", p.role)
            )
        }
        return JSONObject()
            .put("connected", st.connected)
            .put("status", st.statusLabel)
            .put("transport", st.transport)
            .put("online", arr)
            .put("headset_with", st.headsetWith)
            .toString()
    }

    private suspend fun buildEndpoints(cfg: LumeConfig): List<Pair<String, String>> {
        val out = mutableListOf<Pair<String, String>>()
        if (cfg.relayWssUrl.isNotBlank()) {
            out += "vps" to cfg.relayWssUrl
        }
        if (cfg.tailscaleWsUrl.isNotBlank()) {
            out += "tailscale" to cfg.tailscaleWsUrl
        }
        if (cfg.hubBtMac.isNotBlank()) {
            val mac = cfg.hubBtMac.lowercase()
            val neigh = shizuku.exec("ip -4 neigh").getOrNull().orEmpty()
            for (line in neigh.lineSequence()) {
                if (line.lowercase().contains(mac)) {
                    val ip = line.trim().split(Regex("\\s+")).firstOrNull()
                    if (!ip.isNullOrBlank()) {
                        out += "bluetooth" to "ws://$ip:4780/ws"
                    }
                }
            }
        }
        return out
    }

    private suspend fun runSingleSession(
        cfg: LumeConfig,
        transport: String,
        url: String
    ): Boolean {
        val closed = CompletableDeferred<Boolean>()
        var welcomed = false

        val request = Request.Builder().url(url).build()
        val ws = okHttp.newWebSocket(
            request,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    activeSocket = webSocket
                    val hello = JSONObject()
                        .put("t", "hello")
                        .put("token", cfg.token)
                        .put("device_id", cfg.deviceId)
                        .put("name", cfg.deviceName)
                        .put("role", "android")
                        .put(
                            "capabilities",
                            JSONArray(listOf("shell", "clipboard", "bt", "phone_status", "bus", "sidecar"))
                        )
                        .put("version", 1)
                    webSocket.send(hello.toString())
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    scope.launch {
                        val wasWelcome = handleIncomingMessage(text, transport)
                        if (wasWelcome) welcomed = true
                    }
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    if (activeSocket === webSocket) activeSocket = null
                    _connectionState.value = _connectionState.value.copy(
                        connected = false,
                        statusLabel = "Desconectado ($reason)"
                    )
                    if (!closed.isCompleted) closed.complete(welcomed)
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    if (activeSocket === webSocket) activeSocket = null
                    _connectionState.value = _connectionState.value.copy(
                        connected = false,
                        statusLabel = "Sem conexão",
                        lastError = t.message
                    )
                    if (!closed.isCompleted) closed.complete(welcomed)
                }
            }
        )

        val res = closed.await()
        ws.cancel()
        return res
    }

    private suspend fun handleIncomingMessage(raw: String, transport: String): Boolean {
        val m = runCatching { JSONObject(raw) }.getOrNull() ?: return false
        when (m.optString("t")) {
            "welcome" -> {
                val peers = parsePeers(m.optJSONArray("online"))
                _connectionState.value = _connectionState.value.copy(
                    connected = true,
                    statusLabel = "Conectado",
                    transport = transport,
                    onlineDevices = peers,
                    lastError = null
                )
                return true
            }

            "devices" -> {
                val peers = parsePeers(m.optJSONArray("online"))
                _connectionState.value = _connectionState.value.copy(onlineDevices = peers)
            }

            "ping" -> {
                val pong = JSONObject().put("t", "pong").put("ts", m.optLong("ts"))
                sendRaw(pong.toString())
            }

            "clip" -> handleRemoteClip(m)
            "shell_req" -> handleShellReq(m)
            "phone_status_req" -> handlePhoneStatusReq(m)
            "radio_set_req" -> handleRadioSetReq(m)
            "bt_req" -> handleBtReq(m)
            "sidecar_offer" -> handleSidecarOffer(m)
            "sidecar_stop" -> {
                val sid = m.optString("session_id", "")
                _sidecarStopEvents.tryEmit(sid)
            }

            "headset_state" -> {
                val rid = m.optString("rid", "")
                val withDev = m.optString("with", "")
                if (withDev.isNotBlank()) {
                    _connectionState.value = _connectionState.value.copy(headsetWith = withDev)
                }
                if (rid.isNotBlank()) {
                    pendingHeadset.remove(rid)?.complete(raw)
                }
            }

            "bus" -> {
                val from = m.optString("from", "")
                val topic = m.optString("topic", "")
                // Of nobody else: it does not reach the satellite apps.
                if (topic == SealedRequests.TOPIC) {
                    m.optJSONObject("payload")?.let { sealed.hear(from, if (transport == "vps") "relay" else "direct", it) }
                    return false
                }
                val payload = m.opt("payload")?.toString().orEmpty()
                if (topic == SidecarHosts.TOPIC) {
                    // Where the desktop's Sidecar listens (F49): no address to type for Wi-Fi.
                    val announced = SidecarHosts.parse(payload, from)
                    if (announced != null) {
                        val new = SidecarHosts.hear(context, announced)
                        if (new != null) (context.applicationContext as LumeApp).sidecarAsk.hosts(new)
                    } else {
                        Log.w("LumeConnection", "Sidecar of $from announced nothing this app can use (another protocol, or no address)")
                    }
                }
                if (topic == UniversalHosts.TOPIC) universal.announced(payload)
                _busEvents.tryEmit(IncomingBusEvent(from, topic, payload))
            }
        }
        return false
    }

    private fun handleSidecarOffer(m: JSONObject) {
        val rid = m.optString("rid", "")
        val from = m.optString("from", "desktop")
        val sessionId = m.optString("session_id", "")
        val port = m.optInt("port", SidecarProtocol.DEFAULT_PORT)
        val authToken = m.optString("auth_token", "")
        val mode = m.optString("mode", "extend")
        val bitrateKbps = m.optInt("bitrate_kbps", 20_000)
        val ipsArr = m.optJSONArray("host_ips")
        val hostIps = buildList {
            if (m.optBoolean("usb_ready", false)) add("127.0.0.1")
            if (ipsArr != null) {
                for (i in 0 until ipsArr.length()) {
                    val ip = ipsArr.optString(i, "")
                    // Whoever has the relay can send this, with a token of its own making.
                    val home = ip == SidecarTargets.USB_HOST || HomeAddress.of(ip, tailnet = true) != null
                    if (home && ip !in this && size < SidecarHosts.MAX_HOSTS) add(ip)
                }
            }
        }

        val dm = context.resources.displayMetrics
        val width = (dm.widthPixels and 1.inv()).coerceAtLeast(640)
        val height = (dm.heightPixels and 1.inv()).coerceAtLeast(480)
        val fps = 60

        fun answer(accepted: Boolean, error: String?) {
            val answer = JSONObject()
                .put("t", "sidecar_answer")
                .put("rid", rid)
                .put("to", from)
                .put("session_id", sessionId)
                .put("accepted", accepted)
                .put("width", width)
                .put("height", height)
                .put("fps", fps)
                .put("dpi", dm.densityDpi)
            if (error != null) answer.put("error", error)
            sendRaw(answer.toString())
        }

        // Without a token, the paired one would be used.
        if (hostIps.isEmpty() || authToken.isBlank() || port !in 1..65535) {
            Log.w("LumeConnection", "Sidecar offer refused: no address of the home network, or incomplete")
            answer(false, "no address of the home network, or incomplete")
            return
        }
        val open = SidecarActivity.intent(
            context = context,
            hostIps = hostIps,
            port = port,
            token = authToken,
            mode = mode,
            width = width,
            height = height,
            fps = fps,
            bitrateKbps = bitrateKbps
        )
        // Through the relay or straight from the desktop's port, it proves the token at most.
        (context.applicationContext as LumeApp).sidecarAsk.offer(from, hostIps, port, open, ::answer)
    }

    /** A clip from the computer: checked ([RemoteClip.parse]) before anything is decoded or set. */
    internal suspend fun handleRemoteClip(m: JSONObject) {
        if (!settings.load().clipSyncEnabled) return
        val from = m.optString("from", "pc")
        when (val clip = RemoteClip.parse(m)) {
            is RemoteClip.Text -> {
                // Shizuku first (its monitor knows the clip is ours); without it (not running,
                // as after a reboot) the app writes it itself: writing needs no focus.
                val set = RemoteClip.deliverText(
                    viaShizuku = { shizuku.setClipboardText(clip.text, clip.secret).getOrDefault(false) },
                    own = { setOwnTextClip(clip.text, clip.secret) },
                )
                if (set) appendClipLog("in", from, if (clip.secret) "••••••••" else clip.text.take(80), clip.secret)
            }
            is RemoteClip.Image -> applyReceivedImageClipboard(from, clip.mime, clip.b64)
            null -> Log.w("LumeConnection", "clip from $from left out (empty, too big or of an unknown kind)")
        }
    }

    private fun setOwnTextClip(text: String, secret: Boolean): Boolean = runCatching {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        // The label the Shizuku monitor takes as ours: it does not send it back.
        val cd = ClipData.newPlainText(ClipLimits.APP_LABEL, text)
        if (secret) {
            cd.description.extras = android.os.PersistableBundle().apply {
                putBoolean("android.content.extra.IS_SENSITIVE", true)
            }
        }
        cm.setPrimaryClip(cd)
    }.onFailure { Log.w("LumeConnection", "cannot set the clip: $it") }.isSuccess

    private fun applyReceivedImageClipboard(from: String, mime: String, b64: String) {
        runCatching {
            val bytes = RemoteClip.decoded(Base64.decode(b64, Base64.DEFAULT)) ?: run {
                Log.w("LumeConnection", "image from $from left out (empty or over ${ClipLimits.MAX_IMAGE_BYTES} bytes)")
                return
            }
            val head = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, head)
            if (!RemoteClip.fits(head.outWidth, head.outHeight)) {
                Log.w("LumeConnection", "image from $from left out (no image, or too many pixels)")
                return
            }
            val ext = when (mime) {
                "image/jpeg" -> "jpg"
                "image/webp" -> "webp"
                "image/gif" -> "gif"
                else -> "png"
            }
            val dir = File(context.filesDir, "received").apply { mkdirs() }
            val file = File(dir, "clip-${System.currentTimeMillis()}.$ext")
            file.writeBytes(bytes)

            // Keep only the 30 most recent received images.
            dir.listFiles()?.sortedByDescending { it.lastModified() }?.drop(30)?.forEach { it.delete() }

            val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            val cd = ClipData(ClipDescription("lume-connect", arrayOf(mime)), ClipData.Item(uri))
            cm.setPrimaryClip(cd)
            appendClipLog("in", from, "Imagem $mime (${bytes.size / 1024} KB)", false)
        }
    }

    private suspend fun handleShellReq(m: JSONObject) {
        val rid = m.optString("rid")
        val from = m.optString("from")
        val command = m.optString("command")
        val t0 = System.currentTimeMillis()
        // It came in the open, and the relay could have written it.
        val result = if (PairProvider.of(context).running()) Result.failure(IllegalStateException("pairing: ask again when it ends"))
            else if (PairRecord.of(context).standing() == Standing.OLD) shizuku.exec(command)
            else Result.failure(SecurityException("no_pair_key: only sealed commands are taken here"))
        val ms = System.currentTimeMillis() - t0
        val stdout = result.getOrElse { "ERROR: ${it.message}" }
        val exitCode = if (result.isFailure) -1 else if (stdout.startsWith("EXIT=")) {
            stdout.substringAfter("EXIT=").substringBefore('\n').toIntOrNull() ?: 1
        } else 0
        val reply = JSONObject()
            .put("t", "shell_res")
            .put("rid", rid)
            .put("to", from)
            .put("ok", result.isSuccess && exitCode == 0)
            .put("exit_code", exitCode)
            .put("stdout", stdout)
            .put("ms", ms)
        sendRaw(reply.toString())
    }

    private suspend fun handlePhoneStatusReq(m: JSONObject) {
        val rid = m.optString("rid")
        val from = m.optString("from")
        val t0 = System.currentTimeMillis()
        val res = shizuku.readPhoneStatusJson()
        val ms = System.currentTimeMillis() - t0
        val reply = JSONObject()
            .put("t", "phone_status_res")
            .put("rid", rid)
            .put("to", from)
            .put("ms", ms)
        if (res.isSuccess) {
            reply.put("ok", true)
            reply.put("status", JSONObject(res.getOrThrow()))
            reply.put("error", JSONObject.NULL)
        } else {
            reply.put("ok", false)
            reply.put("status", JSONObject.NULL)
            reply.put("error", res.exceptionOrNull()?.message ?: "shizuku indisponível")
        }
        sendRaw(reply.toString())
    }

    private suspend fun handleRadioSetReq(m: JSONObject) {
        val rid = m.optString("rid")
        val from = m.optString("from")
        val radio = m.optString("radio")
        val enabled = m.optBoolean("enabled")

        val cmd = when (radio) {
            "wifi" -> if (enabled) "svc wifi enable" else "svc wifi disable"
            "data" -> if (enabled) "svc data enable" else "svc data disable"
            "airplane" -> if (enabled) "cmd connectivity airplane-mode enable" else "cmd connectivity airplane-mode disable"
            else -> null
        }

        if (cmd == null) {
            sendRaw(
                JSONObject()
                    .put("t", "radio_set_res")
                    .put("rid", rid)
                    .put("to", from)
                    .put("ok", false)
                    .put("error", "unknown radio: $radio")
                    .toString()
            )
            return
        }

        // Send reply BEFORE turning off Wi-Fi/Airplane so the PC gets the ACK cleanly.
        val detach = (radio == "airplane" && enabled) || (radio == "wifi" && !enabled)
        if (detach) {
            sendRaw(
                JSONObject()
                    .put("t", "radio_set_res")
                    .put("rid", rid)
                    .put("to", from)
                    .put("ok", true)
                    .put("error", JSONObject.NULL)
                    .toString()
            )
            delay(300)
            shizuku.exec(cmd)
        } else {
            val res = shizuku.exec(cmd)
            sendRaw(
                JSONObject()
                    .put("t", "radio_set_res")
                    .put("rid", rid)
                    .put("to", from)
                    .put("ok", res.isSuccess)
                    .put("error", res.exceptionOrNull()?.message ?: JSONObject.NULL)
                    .toString()
            )
        }
    }

    private suspend fun handleBtReq(m: JSONObject) {
        val rid = m.optString("rid")
        val from = m.optString("from")
        val op = m.optString("op")
        val mac = m.optString("mac", "")
        val waitMs = m.optInt("wait_ms", 8000)
        val rounds = m.optInt("rounds", 3)
        val strongMs = m.optInt("strong_ms", 0)
        val hold = m.optBoolean("hold", false)

        val rawJson = if (op == "list") {
            shizuku.btListJson().getOrElse {
                JSONObject().put("ok", false).put("error", it.message).toString()
            }
        } else {
            shizuku.btOpJson(op, mac, waitMs, rounds, strongMs, hold).getOrElse {
                JSONObject().put("ok", false).put("error", it.message).toString()
            }
        }

        val parsed = runCatching { JSONObject(rawJson) }.getOrElse { JSONObject().put("ok", false) }
        parsed.put("t", "bt_res")
        parsed.put("rid", rid)
        parsed.put("to", from)
        parsed.put("op", op)
        if (!parsed.has("ms")) parsed.put("ms", 0)
        sendRaw(parsed.toString())
    }

    private fun parsePeers(arr: JSONArray?): List<OnlinePeer> {
        if (arr == null) return emptyList()
        val list = mutableListOf<OnlinePeer>()
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            list += OnlinePeer(
                deviceId = o.optString("device_id"),
                name = o.optString("name", o.optString("device_id")),
                role = o.optString("role", "unknown")
            )
        }
        return list
    }

    /**
     * A password copied here stays here, and a toast and the clipboard page say so: without a
     * word it would look like a fault. Only while there is a computer it could have gone to.
     */
    private fun secretStays() {
        if (activeSocket == null) return
        appendClipLog("kept", "", "Senha não enviada", true)
        scope.launch(Dispatchers.Main) {
            runCatching { Toast.makeText(context, "Senha não enviada ao computador", Toast.LENGTH_SHORT).show() }
        }
    }

    private fun appendClipLog(dir: String, peer: String, preview: String, secret: Boolean) {
        val next = listOf(ClipLogItem(dir, peer, preview, secret)) + _clipHistory.value
        _clipHistory.value = next.take(30)
    }

    private fun shaHex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        val sb = StringBuilder(32)
        for (i in 0 until 16) sb.append(String.format("%02x", digest[i]))
        return sb.toString()
    }
}
