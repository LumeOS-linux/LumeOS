package com.lume.connect.shizuku

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothProfile
import android.content.AttributionSource
import android.content.ClipData
import android.net.Uri
import android.os.Binder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.ByteArrayOutputStream
import java.io.InputStreamReader
import java.lang.reflect.Method
import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import java.util.concurrent.Executors
import kotlin.system.exitProcess

/**
 * Single warm daemon running inside Shizuku (`.daemon(true)`): uid 2000, or root when
 * Shizuku was started with root (the clipboard then goes through [ClipHelperMain]).
 * Replaces `rish`, `/data/local/tmp/clipsync/clipd.jar`, `BtCtl`, and SSH phone-status polling.
 */
class LumeShellService : ILumeShellService.Stub() {

    private val clipExecutor = Executors.newSingleThreadExecutor()
    private val btLock = Any()

    @Volatile
    private var clipCallback: ILumeClipboardCallback? = null

    @Volatile
    private var clipListenerRegistered = false

    @Volatile
    private var lastClipHash = ""

    @Volatile
    private var btAdapterCached: BluetoothAdapter? = null

    @Volatile
    private var enabledBtByUs = false

    @Volatile
    private var holdReenablePending = false

    @Volatile
    private var holdGeneration = 0L

    override fun destroy() {
        clipCallback = null
        clipHelper?.destroy()
        clipExecutor.shutdownNow()
        exitProcess(0)
    }

    override fun getUid(): Int = Process.myUid()

    override fun exec(command: String): String {
        return try {
            val process = ProcessBuilder("sh", "-c", command)
                .redirectErrorStream(true)
                .start()
            val out = BufferedReader(InputStreamReader(process.inputStream)).use { it.readText() }
            val code = process.waitFor()
            if (code == 0) out.trim() else "EXIT=$code\n${out.trim()}"
        } catch (e: Throwable) {
            "ERROR: ${e.message}"
        }
    }

    // -------------------------------------------------------------------------
    // Clipboard as com.android.shell (READ_CLIPBOARD_IN_BACKGROUND)
    // -------------------------------------------------------------------------

    private val clipboard = ShellClipboard(SHELL_PKG)

    /** The uid 2000 reader, when this service runs as root (see [ClipReader]). */
    @Volatile
    private var clipHelper: java.lang.Process? = null
    @Volatile
    private var clipHelperIn: java.io.Writer? = null
    private var helperBackoffMs = 2_000L

    @Synchronized
    override fun startClipboardMonitor(callback: ILumeClipboardCallback?): Boolean {
        clipCallback = callback
        if (clipListenerRegistered) return true
        return try {
            when (val reader = clipReader()) {
                ClipReader.InProcess -> {
                    clipboard.get()?.let { cd ->
                        cd.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()?.let {
                            lastClipHash = shaHex(it.toByteArray(StandardCharsets.UTF_8))
                        }
                    }
                    clipboard.listen { clipExecutor.execute { onLocalClip { clipboard.get() } } }
                }
                is ClipReader.Helper -> startClipHelper(reader.command)
                is ClipReader.None -> {
                    Log.w(TAG, "clipboard monitor off: ${reader.why}")
                    return false
                }
            }
            clipListenerRegistered = true
            true
        } catch (t: Throwable) {
            Log.w(TAG, "clipboard monitor failed: $t")
            false
        }
    }

    override fun stopClipboardMonitor() {
        clipCallback = null
    }

    override fun setClipboardText(text: String, secret: Boolean): Boolean {
        return try {
            val hash = shaHex(text.toByteArray(StandardCharsets.UTF_8))
            lastClipHash = hash
            val helper = clipHelperIn
            if (helper != null && runCatching {
                    synchronized(helper) {
                        helper.write(
                            JSONObject().put("t", "set").put("label", APP_LABEL)
                                .put("text", text).put("secret", secret).toString() + "\n"
                        )
                        helper.flush()
                    }
                }.isSuccess
            ) {
                return true
            }
            // Writing is allowed from uid 2000 and from root alike.
            clipboard.set(ClipHelperMain.textClip(APP_LABEL, text, secret))
            true
        } catch (_: Throwable) {
            false
        }
    }

    override fun readContentUri(uriString: String): ByteArray {
        return try {
            readUriProvider(uriString)
        } catch (_: Throwable) {
            readUriFallback(uriString)
        }
    }

    private fun clipReader(): ClipReader {
        val uid = Process.myUid()
        if (uid != ShellClipboard.ROOT_UID) return ClipReader.plan(uid, null, null)
        val su = ClipReader.findSu { java.io.File(it).exists() }
        val pkg = runCatching { java.io.File("/proc/self/cmdline").readText() }.getOrNull()
            ?.let { ClipReader.packageOf(it) }
        val apk = pkg?.let { ClipReader.apkOf(exec("pm path $it")) }
        return ClipReader.plan(uid, su, apk)
    }

    /** Starts the uid 2000 reader; it is started again if it ends while a callback wants clips. */
    private fun startClipHelper(command: List<String>) {
        val p = ProcessBuilder(command).start()
        clipHelper = p
        clipHelperIn = java.io.OutputStreamWriter(p.outputStream, Charsets.UTF_8)
        val started = System.currentTimeMillis()
        Thread({
            runCatching {
                p.errorStream.bufferedReader().forEachLine { Log.w(TAG, "clip helper: $it") }
            }
        }, "lume-clip-helper-err").start()
        Thread(run@{
            runCatching {
                p.inputStream.bufferedReader(Charsets.UTF_8).forEachLine { line ->
                    val msg = runCatching { JSONObject(line) }.getOrNull() ?: return@forEachLine
                    when (msg.optString("t")) {
                        "ready" -> Log.i(TAG, "clipboard read at uid 2000 by the helper")
                        "clip" -> clipExecutor.execute { onLocalClip(msg) }
                    }
                }
            }
            val code = runCatching { p.waitFor() }.getOrDefault(-1)
            if (clipHelper !== p) return@run
            clipHelper = null
            clipHelperIn = null
            if (System.currentTimeMillis() - started > 60_000L) helperBackoffMs = 2_000L
            Log.w(TAG, "clip helper ended ($code); again in ${helperBackoffMs} ms")
            val wait = helperBackoffMs
            helperBackoffMs = (helperBackoffMs * 2).coerceAtMost(60_000L)
            Thread.sleep(wait)
            if (clipCallback != null) runCatching { startClipHelper(command) }
                .onFailure { Log.w(TAG, "clip helper: cannot start again: $it") }
        }, "lume-clip-helper").start()
    }

    /** A change read in this process (uid 2000 only). */
    private fun onLocalClip(read: () -> ClipData?) {
        try {
            val cd = read() ?: return
            onLocalClip(ClipHelperMain.describe(cd) ?: return)
        } catch (_: Throwable) {
            // Ignore transient binder/clip errors
        }
    }

    /** A change, as [ClipHelperMain.describe] puts it: sent to the app unless it is ours. */
    private fun onLocalClip(msg: JSONObject) {
        val cb = clipCallback ?: return
        try {
            if (msg.optString("label") == APP_LABEL) return
            val uri = msg.optString("uri", "")
            val mime = msg.optString("mime", "")
            if (uri.isNotEmpty() && mime.isNotEmpty()) {
                cb.onLocalImageClip(uri, mime)
                return
            }
            if (!msg.has("text")) return
            val text = msg.optString("text", "")
            if (text.isEmpty() || text.length > MAX_CLIP_CHARS) return
            val hash = shaHex(text.toByteArray(StandardCharsets.UTF_8))
            if (hash == lastClipHash) return
            lastClipHash = hash
            cb.onLocalTextClip(text, hash, msg.optBoolean("secret"))
        } catch (_: Throwable) {
            // The app went away: it attaches again.
        }
    }

    private fun readUriProvider(uriStr: String): ByteArray {
        val uri = Uri.parse(uriStr)
        val auth = uri.authority ?: throw IllegalArgumentException("missing authority")
        val am = Class.forName("android.app.ActivityManager").getMethod("getService").invoke(null)
        val token = Binder()
        val getMethod = am.javaClass.methods.first {
            it.name == "getContentProviderExternal" && it.parameterCount == 4
        }
        val holder = getMethod.invoke(am, auth, 0, token, "lume-shell")
            ?: throw IllegalStateException("no provider for $auth")
        val provider = holder.javaClass.getField("provider").get(holder)
        try {
            var pfd: ParcelFileDescriptor? = null
            var last: Throwable? = null
            for (m in provider.javaClass.methods) {
                if (m.name != "openFile") continue
                val ps = m.parameterTypes
                val args = arrayOfNulls<Any>(ps.size)
                var afterUri = false
                var pkgDone = false
                for (i in ps.indices) {
                    val p = ps[i]
                    when {
                        p == Uri::class.java -> {
                            args[i] = uri
                            afterUri = true
                        }
                        p == String::class.java -> {
                            if (afterUri) {
                                args[i] = "r"
                                afterUri = false
                            } else {
                                args[i] = if (pkgDone) null else SHELL_PKG
                                pkgDone = true
                            }
                        }
                        p.name == "android.content.AttributionSource" -> {
                            args[i] = AttributionSource.Builder(Process.myUid())
                                .setPackageName(SHELL_PKG)
                                .build()
                        }
                        else -> args[i] = null
                    }
                }
                try {
                    pfd = m.invoke(provider, *args) as? ParcelFileDescriptor
                    if (pfd != null) break
                } catch (e: Throwable) {
                    last = e
                }
            }
            if (pfd == null) throw last ?: NoSuchMethodException("openFile")
            ParcelFileDescriptor.AutoCloseInputStream(pfd).use { input ->
                val out = ByteArrayOutputStream()
                val buf = ByteArray(131_072)
                var n: Int
                while (input.read(buf).also { n = it } > 0) {
                    out.write(buf, 0, n)
                    if (out.size() > MAX_IMAGE_BYTES) break
                }
                return out.toByteArray()
            }
        } finally {
            for (m in am.javaClass.methods) {
                try {
                    if (m.name == "removeContentProviderExternalAsUser") {
                        m.invoke(am, auth, token, 0)
                        break
                    }
                    if (m.name == "removeContentProviderExternal") {
                        m.invoke(am, auth, token)
                        break
                    }
                } catch (_: Throwable) {
                }
            }
        }
    }

    private fun readUriFallback(uriStr: String): ByteArray {
        return try {
            val p = ProcessBuilder("content", "read", "--uri", uriStr).start()
            val out = ByteArrayOutputStream()
            val buf = ByteArray(65_536)
            var n: Int
            while (p.inputStream.read(buf).also { n = it } > 0) {
                out.write(buf, 0, n)
                if (out.size() > MAX_IMAGE_BYTES) break
            }
            p.destroy()
            out.toByteArray()
        } catch (_: Throwable) {
            ByteArray(0)
        }
    }

    // -------------------------------------------------------------------------
    // Native BtCtl via com.android.shell (BLUETOOTH_PRIVILEGED)
    // -------------------------------------------------------------------------

    @Synchronized
    @SuppressLint("BlockedPrivateApi", "DiscouragedPrivateApi")
    @Suppress("DEPRECATION")
    private fun getBluetoothAdapter(): BluetoothAdapter {
        btAdapterCached?.let { return it }
        if (Looper.getMainLooper() == null) {
            Looper.prepareMainLooper()
        }
        try {
            val bsm = Class.forName("android.os.BluetoothServiceManager")
            val mgr = bsm.getDeclaredConstructor().newInstance()
            val init = Class.forName("android.bluetooth.BluetoothFrameworkInitializer")
            init.getMethod("setBluetoothServiceManager", bsm).invoke(null, mgr)
        } catch (_: Throwable) {
            // Already registered
        }
        val src = AttributionSource.Builder(Process.myUid())
            .setPackageName(SHELL_PKG)
            .build()
        val create = BluetoothAdapter::class.java.getDeclaredMethod("createAdapter", AttributionSource::class.java)
        create.isAccessible = true
        val ad = create.invoke(null, src) as BluetoothAdapter
        btAdapterCached = ad
        return ad
    }

    private fun bredrUp(device: BluetoothDevice): Boolean? {
        return try {
            val m = BluetoothDevice::class.java.getMethod("getConnectionHandle", Int::class.javaPrimitiveType)
            val handle = m.invoke(device, BluetoothDevice.TRANSPORT_BREDR) as Int
            handle >= 0
        } catch (_: Throwable) {
            null
        }
    }

    private fun hasAudioProfile(ad: BluetoothAdapter, device: BluetoothDevice): Boolean {
        val bredr = bredrUp(device)
        if (bredr == null) {
            return runCatching {
                BluetoothDevice::class.java.getMethod("isConnected").invoke(device) as Boolean
            }.getOrDefault(false)
        }
        if (!bredr) return false
        val profiles = intArrayOf(BluetoothProfile.A2DP, BluetoothProfile.HEADSET, 22 /* LE_AUDIO */)
        for (p in profiles) {
            val connected = runCatching {
                ad.getProfileConnectionState(p) == BluetoothProfile.STATE_CONNECTED
            }.getOrDefault(false)
            if (connected) return true
        }
        return false
    }

    @Suppress("MissingPermission")
    override fun btListJson(): String {
        return synchronized(btLock) {
            try {
                val ad = getBluetoothAdapter()
                val arr = JSONArray()
                val isConnectedM = BluetoothDevice::class.java.getMethod("isConnected")
                val batteryM = BluetoothDevice::class.java.getMethod("getBatteryLevel")
                val handleM: Method? = runCatching {
                    BluetoothDevice::class.java.getMethod("getConnectionHandle", Int::class.javaPrimitiveType)
                }.getOrNull()

                for (d in ad.bondedDevices.orEmpty()) {
                    val o = JSONObject()
                    o.put("mac", d.address)
                    val alias = runCatching { d.alias }.getOrNull()
                    o.put("name", alias ?: d.name ?: d.address)
                    o.put("connected", isConnectedM.invoke(d) as? Boolean ?: false)
                    if (handleM != null) {
                        runCatching { o.put("bredr", (handleM.invoke(d, BluetoothDevice.TRANSPORT_BREDR) as Int) >= 0) }
                        runCatching { o.put("le", (handleM.invoke(d, BluetoothDevice.TRANSPORT_LE) as Int) >= 0) }
                    }
                    o.put("audio", hasAudioProfile(ad, d))
                    runCatching { o.put("battery", batteryM.invoke(d) as Int) }
                    o.put("major", d.bluetoothClass?.majorDeviceClass ?: -1)
                    arr.put(o)
                }
                JSONObject().put("ok", true).put("devices", arr).toString()
            } catch (t: Throwable) {
                JSONObject().put("ok", false).put("error", t.toString()).toString()
            }
        }
    }

    @Suppress("MissingPermission")
    override fun btOpJson(
        op: String,
        mac: String,
        waitMs: Int,
        rounds: Int,
        strongMs: Int,
        hold: Boolean
    ): String {
        return synchronized(btLock) {
            val t0 = System.currentTimeMillis()
            val r = JSONObject()
            try {
                val ad = getBluetoothAdapter()
                if (op == "religa") {
                    r.put("religou", holdReenablePending)
                    reenableHeldBt(ad)
                    r.put("ok", true)
                    r.put("ms", System.currentTimeMillis() - t0)
                    return@synchronized r.toString()
                }

                if (op == "connect") holdReenablePending = false

                if (!ad.isEnabled && op == "connect") {
                    ad.javaClass.getMethod("enable").invoke(ad)
                    repeat(40) {
                        if (ad.isEnabled) return@repeat
                        Thread.sleep(250)
                    }
                    Thread.sleep(1500)
                    enabledBtByUs = true
                    r.put("enabled_bt", true)
                }

                r.put("on", ad.isEnabled)
                if (!ad.isEnabled) {
                    r.put("ok", op == "disconnect" || op == "state")
                    r.put("bredr", false)
                    r.put("ms", System.currentTimeMillis() - t0)
                    return@synchronized r.toString()
                }

                val dev = ad.getRemoteDevice(mac.uppercase())
                when (op) {
                    "state" -> r.put("ok", true)
                    "disconnect" -> {
                        var link = bredrUp(dev)
                        if (hasAudioProfile(ad, dev) || link == true) {
                            val rc = BluetoothDevice::class.java.getMethod("disconnect").invoke(dev) as Int
                            r.put("rc", rc)
                            val endAt = System.currentTimeMillis() + waitMs
                            val strongAt = if (strongMs > 0) System.currentTimeMillis() + strongMs else Long.MAX_VALUE
                            while (System.currentTimeMillis() < endAt) {
                                link = bredrUp(dev)
                                if (!hasAudioProfile(ad, dev) && link != true) break
                                if (System.currentTimeMillis() > strongAt || enabledBtByUs) {
                                    r.put("forte", !enabledBtByUs)
                                    ad.javaClass.getMethod("disable").invoke(ad)
                                    repeat(40) {
                                        if (!ad.isEnabled) return@repeat
                                        Thread.sleep(100)
                                    }
                                    if (enabledBtByUs) {
                                        enabledBtByUs = false
                                        r.put("disabled_bt", true)
                                    } else if (hold) {
                                        holdReenablePending = true
                                        val gen = ++holdGeneration
                                        r.put("religar", true)
                                        Thread {
                                            try {
                                                Thread.sleep(30_000)
                                                if (gen == holdGeneration) reenableHeldBt(ad)
                                            } catch (_: Throwable) {
                                            }
                                        }.start()
                                    } else {
                                        ad.javaClass.getMethod("enable").invoke(ad)
                                    }
                                    break
                                }
                                Thread.sleep(50)
                            }
                        }
                        val finalLink = if (ad.isEnabled) bredrUp(dev) else false
                        r.put("free", finalLink != true)
                        r.put("ok", !ad.isEnabled || !hasAudioProfile(ad, dev))
                    }
                    "connect" -> {
                        val connectM = BluetoothDevice::class.java.getMethod("connect")
                        var ok = hasAudioProfile(ad, dev)
                        for (i in 0 until rounds) {
                            if (ok) break
                            r.put("rounds", i + 1)
                            r.put("rc", connectM.invoke(dev) as Int)
                            val endAt = System.currentTimeMillis() + waitMs
                            while (!ok && System.currentTimeMillis() < endAt) {
                                ok = hasAudioProfile(ad, dev)
                                if (!ok) Thread.sleep(50)
                            }
                        }
                        r.put("ok", ok)
                    }
                    else -> {
                        r.put("ok", false)
                        r.put("error", "unknown bt op: $op")
                    }
                }

                if (ad.isEnabled) {
                    r.put("bredr", bredrUp(dev) == true)
                    r.put("audio", hasAudioProfile(ad, dev))
                    runCatching {
                        val bat = BluetoothDevice::class.java.getMethod("getBatteryLevel").invoke(dev) as Int
                        r.put("battery", bat)
                    }
                }
            } catch (t: Throwable) {
                r.put("ok", false)
                r.put("error", (t.cause ?: t).toString())
            }
            r.put("ms", System.currentTimeMillis() - t0)
            r.toString()
        }
    }

    private fun reenableHeldBt(ad: BluetoothAdapter) {
        if (!holdReenablePending) return
        holdReenablePending = false
        if (!ad.isEnabled) {
            runCatching { ad.javaClass.getMethod("enable").invoke(ad) }
        }
    }

    // -------------------------------------------------------------------------
    // Instant Phone Status (replaces 2.5s phone-status.py SSH polling)
    // -------------------------------------------------------------------------

    override fun readPhoneStatusJson(): String {
        val raw = exec(
            """
            echo apm=$(settings get global airplane_mode_on)
            echo data=$(settings get global mobile_data)
            echo wifi_on=$(settings get global wifi_on)
            echo data_slot=$(settings get global multi_sim_data_call_slot)
            echo net_type=$(getprop gsm.network.type)
            echo operator=$(getprop gsm.operator.alpha)
            dumpsys battery 2>/dev/null | grep -E '^  (AC powered|USB powered|Wireless powered|status|level|temperature):' | sed 's/^  /bat:/'
            cmd wifi status 2>/dev/null | grep -m1 'WifiInfo:' | cut -c1-400 | sed 's/^/wifiinfo=/'
            dumpsys telephony.registry 2>/dev/null | grep -m1 'mSignalStrength=' | cut -c1-600 | sed 's/^ */cell=/'
            """.trimIndent()
        )

        val kv = HashMap<String, String>()
        val bat = HashMap<String, String>()
        for (line in raw.lineSequence()) {
            when {
                line.startsWith("bat:") -> {
                    val idx = line.indexOf(':', 4)
                    if (idx > 4) bat[line.substring(4, idx).trim()] = line.substring(idx + 1).trim()
                }
                line.contains('=') -> {
                    val idx = line.indexOf('=')
                    kv[line.substring(0, idx)] = line.substring(idx + 1).trim()
                }
            }
        }

        val plugged = when {
            bat["AC powered"] == "true" -> "AC"
            bat["USB powered"] == "true" -> "USB"
            bat["Wireless powered"] == "true" -> "Wireless"
            else -> ""
        }
        val batStatus = bat["status"]?.toIntOrNull() ?: -1
        val tempRaw = bat["temperature"]?.toIntOrNull()

        val wifiOn = (kv["wifi_on"]?.toIntOrNull() ?: 0) in listOf(1, 2)
        val wifiInfo = kv["wifiinfo"].orEmpty()
        val ssid = Regex("""SSID: "([^"]*)"""").find(wifiInfo)?.groupValues?.getOrNull(1).orEmpty()
        val rssi = Regex("""RSSI: (-?\d+)""").find(wifiInfo)?.groupValues?.getOrNull(1)?.toIntOrNull()
        val supplicant = Regex("""Supplicant state: (\w+)""").find(wifiInfo)?.groupValues?.getOrNull(1)
        val wifiConnected = wifiOn && ssid.isNotEmpty() && (supplicant == null || supplicant == "COMPLETED")

        val cellRaw = kv["cell"].orEmpty()
        val cellLevel = Regex("""\blevel=(\d)""").findAll(cellRaw)
            .mapNotNull { it.groupValues[1].toIntOrNull() }
            .maxOrNull() ?: -1
        val slot = (kv["data_slot"]?.toIntOrNull() ?: 0).coerceAtLeast(0)
        val types = kv["net_type"].orEmpty().split(',')
        val ops = kv["operator"].orEmpty().split(',')
        val netType = types.getOrElse(slot) { types.firstOrNull().orEmpty() }.trim()
            .let { if (it == "Unknown") "" else it }
        val operator = ops.getOrElse(slot) { ops.firstOrNull().orEmpty() }.trim()

        return JSONObject()
            .put("airplane", kv["apm"] == "1")
            .put("mobile_data", kv["data"] == "1")
            .put(
                "battery",
                JSONObject()
                    .put("level", bat["level"]?.toIntOrNull() ?: -1)
                    .put("charging", batStatus == 2)
                    .put("full", batStatus == 5)
                    .put("plugged", plugged)
                    .put("temp_c", if (tempRaw != null) tempRaw / 10.0 else JSONObject.NULL)
            )
            .put(
                "wifi",
                JSONObject()
                    .put("on", wifiOn)
                    .put("connected", wifiConnected)
                    .put("ssid", if (wifiConnected) ssid else "")
                    .put("rssi", if (wifiConnected && rssi != null) rssi else JSONObject.NULL)
            )
            .put(
                "cell",
                JSONObject()
                    .put("level", cellLevel)
                    .put("net_type", netType)
                    .put("operator", operator)
            )
            .toString()
    }

    private fun shaHex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        val sb = StringBuilder(32)
        for (i in 0 until 16) sb.append(String.format("%02x", digest[i]))
        return sb.toString()
    }

    companion object {
        private const val TAG = "LumeShell"
        private const val SHELL_PKG = ShellClipboard.SHELL_PKG
        private const val APP_LABEL = "lume-connect"
        private const val MAX_CLIP_CHARS = 1_000_000
        private const val MAX_IMAGE_BYTES = 10 * 1024 * 1024
    }
}
