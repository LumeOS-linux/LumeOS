package com.lume.connect.shizuku

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothProfile
import android.content.AttributionSource
import android.content.ClipData
import android.content.ClipDescription
import android.net.Uri
import android.os.Binder
import android.os.IBinder
import android.os.Looper
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.os.PersistableBundle
import android.os.Process
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.ByteArrayOutputStream
import java.io.InputStreamReader
import java.lang.reflect.InvocationHandler
import java.lang.reflect.Method
import java.lang.reflect.Proxy
import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import java.util.concurrent.Executors
import kotlin.system.exitProcess

/**
 * Single warm uid=2000 daemon running inside Shizuku (`.daemon(true)`).
 * Replaces `rish`, `/data/local/tmp/clipsync/clipd.jar`, `BtCtl`, and SSH phone-status polling.
 */
class LumeShellService : ILumeShellService.Stub() {

    private val clipExecutor = Executors.newSingleThreadExecutor()
    private val btLock = Any()

    @Volatile
    private var clipboardProxy: Any? = null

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
    // Native IClipboard via com.android.shell (READ_CLIPBOARD_IN_BACKGROUND)
    // -------------------------------------------------------------------------

    @Synchronized
    override fun startClipboardMonitor(callback: ILumeClipboardCallback?): Boolean {
        clipCallback = callback
        if (clipListenerRegistered) return true
        return try {
            ensureClipboardService()
            readClipText()?.let { lastClipHash = shaHex(it.toByteArray(StandardCharsets.UTF_8)) }
            registerPrimaryClipListener()
            clipListenerRegistered = true
            true
        } catch (_: Throwable) {
            false
        }
    }

    override fun stopClipboardMonitor() {
        clipCallback = null
    }

    override fun setClipboardText(text: String, secret: Boolean): Boolean {
        return try {
            ensureClipboardService()
            val hash = shaHex(text.toByteArray(StandardCharsets.UTF_8))
            lastClipHash = hash
            val cd = ClipData.newPlainText(APP_LABEL, text)
            if (secret) {
                val ex = PersistableBundle()
                ex.putBoolean("android.content.extra.IS_SENSITIVE", true)
                cd.description.extras = ex
            }
            callClipboardFlex("setPrimaryClip", cd)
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

    private fun ensureClipboardService() {
        if (clipboardProxy != null) return
        val sm = Class.forName("android.os.ServiceManager")
        val binder = sm.getMethod("getService", String::class.java).invoke(null, "clipboard") as IBinder
        val stub = Class.forName("android.content.IClipboard\$Stub")
        clipboardProxy = stub.getMethod("asInterface", IBinder::class.java).invoke(null, binder)
    }

    private fun registerPrimaryClipListener() {
        val desc = "android.content.IOnPrimaryClipChangedListener"
        val binder = object : Binder() {
            override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
                if (code == FIRST_CALL_TRANSACTION) {
                    clipExecutor.execute { onLocalClipChanged() }
                    return true
                }
                return super.onTransact(code, data, reply, flags)
            }
        }
        binder.attachInterface(null, desc)
        val listenerClass = Class.forName(desc)
        val listener = Proxy.newProxyInstance(
            listenerClass.classLoader,
            arrayOf(listenerClass),
            InvocationHandler { proxy, method, args ->
                when (method.name) {
                    "asBinder" -> binder
                    "dispatchPrimaryClipChanged" -> {
                        clipExecutor.execute { onLocalClipChanged() }
                        null
                    }
                    "hashCode" -> System.identityHashCode(proxy)
                    "equals" -> proxy === args?.firstOrNull()
                    "toString" -> "lume-clip-listener"
                    else -> null
                }
            }
        )
        callClipboardFlex("addPrimaryClipChangedListener", listener)
    }

    private fun onLocalClipChanged() {
        val cb = clipCallback ?: return
        try {
            val cd = callClipboardFlex("getPrimaryClip", null) as? ClipData ?: return
            if (cd.itemCount == 0) return
            val label = cd.description?.label?.toString()
            if (label == APP_LABEL) return

            val item = cd.getItemAt(0)
            val imgMime = findImageMime(cd)
            if (item.uri != null && imgMime != null) {
                cb.onLocalImageClip(item.uri.toString(), imgMime)
                return
            }

            val text = item.text?.toString() ?: return
            if (text.isEmpty() || text.length > MAX_CLIP_CHARS) return
            val hash = shaHex(text.toByteArray(StandardCharsets.UTF_8))
            if (hash == lastClipHash) return
            lastClipHash = hash

            val secret = cd.description?.extras?.getBoolean("android.content.extra.IS_SENSITIVE") == true
            cb.onLocalTextClip(text, hash, secret)
        } catch (_: Throwable) {
            // Ignore transient binder/clip errors
        }
    }

    private fun readClipText(): String? {
        return try {
            val cd = callClipboardFlex("getPrimaryClip", null) as? ClipData ?: return null
            if (cd.itemCount == 0) null else cd.getItemAt(0).text?.toString()
        } catch (_: Throwable) {
            null
        }
    }

    private fun findImageMime(cd: ClipData): String? {
        val d: ClipDescription = cd.description ?: return null
        for (i in 0 until d.mimeTypeCount) {
            val mt = d.getMimeType(i)
            if (mt != null && mt.startsWith("image/")) return mt
        }
        return null
    }

    private fun callClipboardFlex(name: String, main: Any?): Any? {
        val service = clipboardProxy ?: throw IllegalStateException("IClipboard not initialized")
        val methods = service.javaClass.methods
            .filter { it.name == name }
            .sortedByDescending { it.parameterCount }
        var lastError: Throwable? = null
        for (m in methods) {
            val ps = m.parameterTypes
            val args = arrayOfNulls<Any>(ps.size)
            var pkgDone = false
            var mainDone = false
            var ok = true
            for (i in ps.indices) {
                val p = ps[i]
                when {
                    p == String::class.java -> {
                        args[i] = if (pkgDone) null else SHELL_PKG
                        pkgDone = true
                    }
                    p == Int::class.javaPrimitiveType -> args[i] = 0
                    p == Boolean::class.javaPrimitiveType -> args[i] = false
                    !mainDone && main != null && p.isInstance(main) -> {
                        args[i] = main
                        mainDone = true
                    }
                    else -> {
                        ok = false
                        break
                    }
                }
            }
            if (!ok || (main != null && !mainDone)) continue
            try {
                return m.invoke(service, *args)
            } catch (t: Throwable) {
                lastError = t
            }
        }
        throw lastError ?: NoSuchMethodException(name)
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
        private const val SHELL_PKG = "com.android.shell"
        private const val APP_LABEL = "lume-connect"
        private const val MAX_CLIP_CHARS = 1_000_000
        private const val MAX_IMAGE_BYTES = 10 * 1024 * 1024
    }
}
