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
import android.os.SystemClock
import android.util.Log
import org.json.JSONArray
import com.lume.connect.exec.ShellPipe
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.lang.reflect.Method
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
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
    private var btAdapterCached: BluetoothAdapter? = null

    @Volatile
    private var enabledBtByUs = false

    @Volatile
    private var holdReenablePending = false

    @Volatile
    private var holdGeneration = 0L

    override fun destroy() {
        clipCallback = null
        helper?.process?.destroy()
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

    override fun execPiped(command: String, timeoutMs: Long): ParcelFileDescriptor? = try {
        val (read, write) = ParcelFileDescriptor.createPipe().let { it[0] to it[1] }
        try {
            ShellPipe.start(command, timeoutMs, ParcelFileDescriptor.AutoCloseOutputStream(write), SystemClock::elapsedRealtime)
            read
        } catch (e: Throwable) {
            read.close()
            write.close()
            throw e
        }
    } catch (e: Throwable) {
        Log.w("LumeShellService", "no command: ${e.javaClass.simpleName}")
        null
    }

    override fun openHid(): ParcelFileDescriptor? = try {
        val process = ProcessBuilder(HID_TOOL, "-")
            .redirectErrorStream(true)
            .redirectOutput(java.io.File("/dev/null"))
            .start()
        val (read, write) = ParcelFileDescriptor.createPipe().let { it[0] to it[1] }
        val input = ParcelFileDescriptor.AutoCloseInputStream(read)
        Thread({
            runCatching {
                process.outputStream.use { out ->
                    val buf = ByteArray(8192)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        out.write(buf, 0, n)
                        out.flush()
                    }
                }
            }
            // At the end of its input the tool removes the device and goes; else it is made to.
            if (!process.waitFor(2, TimeUnit.SECONDS)) process.destroy()
        }, "lume-hid").apply { priority = Thread.MAX_PRIORITY }.start()
        // A tool that ended by itself: the writer finds the pipe closed.
        Thread({
            process.waitFor()
            runCatching { input.close() }
        }, "lume-hid-end").start()
        write
    } catch (e: Throwable) {
        Log.w("LumeShellService", "no hid: $e")
        null
    }

    // -------------------------------------------------------------------------
    // Clipboard as com.android.shell (READ_CLIPBOARD_IN_BACKGROUND), at uid 2000 only
    // -------------------------------------------------------------------------

    private val clipboard = ShellClipboard(SHELL_PKG)
    private val clipFilter = ClipFilter()

    /** The uid 2000 reader of a root service (see [ClipReader]), with its input. */
    private class HelperLink(val process: java.lang.Process, val input: java.io.Writer)

    @Volatile
    private var helper: HelperLink? = null

    /** How a root service runs things at uid 2000 (`su`, and which of its forms worked). */
    @Volatile
    private var rootShell: ClipReader.Helper? = null
    @Volatile
    private var shellForm = 0
    private val helperAcks = ConcurrentHashMap<Long, CompletableFuture<Boolean>>()
    private val nextAck = AtomicLong(1)

    /**
     * Listens to the clipboard for [callback]. True only once the reader listens: in this
     * process at uid 2000, or (root) once the helper said `ready`. A helper that ends is
     * started again while a callback wants clips; with none left, the monitor is off and the
     * next call here starts it again.
     */
    @Synchronized
    override fun startClipboardMonitor(callback: ILumeClipboardCallback?): Boolean {
        clipCallback = callback
        if (clipListenerRegistered) return true
        return try {
            when (val reader = clipReader()) {
                ClipReader.InProcess -> {
                    clipboard.get()?.let(ClipHelperMain::describe)?.optString("text", "")
                        ?.takeIf { it.isNotEmpty() }?.let { clipFilter.lastTextHash = ClipLimits.shaHex(it) }
                    clipboard.listen { clipExecutor.execute { onLocalClip { clipboard.get() } } }
                }
                is ClipReader.Helper -> {
                    val link = launchHelper(reader) ?: return false
                    superviseHelper(reader, link)
                }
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

    /**
     * Puts text from the computer on the clipboard, at uid 2000: in this process, or through
     * the helper, which answers each `set`. False (the app then writes it itself) when it was
     * not done: no helper, no answer in time, or an error.
     */
    override fun setClipboardText(text: String, secret: Boolean): Boolean {
        if (text.isEmpty() || text.length > ClipLimits.MAX_TEXT_CHARS) return false
        clipFilter.lastTextHash = ClipLimits.shaHex(text)
        return try {
            if (Process.myUid() == ShellClipboard.SHELL_UID) {
                clipboard.set(ClipHelperMain.textClip(APP_LABEL, text, secret))
                true
            } else {
                setThroughHelper(text, secret)
            }
        } catch (_: Throwable) {
            false
        }
    }

    private fun setThroughHelper(text: String, secret: Boolean): Boolean {
        val link = helper ?: return false
        val id = nextAck.getAndIncrement()
        val ack = CompletableFuture<Boolean>()
        helperAcks[id] = ack
        return try {
            val line = JSONObject().put("t", "set").put("id", id).put("label", APP_LABEL)
                .put("text", text).put("secret", secret).toString() + "\n"
            synchronized(link.input) {
                link.input.write(line)
                link.input.flush()
            }
            ack.get(HELPER_ACK_MS, TimeUnit.MILLISECONDS)
        } catch (_: Throwable) {
            false
        } finally {
            helperAcks.remove(id)
        }
    }

    /**
     * The bytes behind a content URI from the clipboard (a copied image), read at uid 2000
     * (the grant the clipboard gave is for com.android.shell), through a pipe: no binder
     * buffer to break. At most [ClipLimits.MAX_IMAGE_BYTES] + 1 bytes come.
     */
    override fun openContentUri(uriString: String): ParcelFileDescriptor? {
        if (!ClipReader.safeContentUri(uriString)) return null
        if (Process.myUid() == ShellClipboard.SHELL_UID) {
            runCatching { openUriProvider(uriString) }.getOrNull()?.let { return it }
            return pipeFrom(listOf("content", "read", "--uri", uriString))
        }
        val shell = rootShell ?: (clipReader() as? ClipReader.Helper) ?: return null
        val forms = ClipReader.asShell(shell.su, "content read --uri '$uriString'")
        return pipeFrom(forms[shellForm.coerceIn(forms.indices)])
    }

    private fun clipReader(): ClipReader {
        val uid = Process.myUid()
        if (uid != ShellClipboard.ROOT_UID) return ClipReader.plan(uid, null, null)
        rootShell?.let { return it }
        val su = ClipReader.findSu { java.io.File(it).exists() }
        val pkg = runCatching { java.io.File("/proc/self/cmdline").readText() }.getOrNull()
            ?.let { ClipReader.packageOf(it) }
        val apk = pkg?.let { ClipReader.apkOf(exec("pm path $it")) }
        return ClipReader.plan(uid, su, apk).also { if (it is ClipReader.Helper) rootShell = it }
    }

    /** Starts the helper, trying each `su` form until one says `ready`. */
    private fun launchHelper(reader: ClipReader.Helper): HelperLink? {
        for ((i, command) in reader.commands.withIndex()) {
            val p = runCatching { ProcessBuilder(command).start() }.getOrNull() ?: continue
            val ready = CountDownLatch(1)
            Thread({
                runCatching { p.errorStream.bufferedReader().forEachLine { Log.w(TAG, "clip helper: $it") } }
            }, "lume-clip-helper-err").start()
            Thread({
                runCatching {
                    p.inputStream.bufferedReader(Charsets.UTF_8).forEachLine { line ->
                        val msg = runCatching { JSONObject(line) }.getOrNull() ?: return@forEachLine
                        when (msg.optString("t")) {
                            "ready" -> ready.countDown()
                            "clip" -> clipExecutor.execute { onLocalClip(msg) }
                            "set_ok", "set_err" -> helperAcks[msg.optLong("id")]?.complete(msg.optString("t") == "set_ok")
                        }
                    }
                }
            }, "lume-clip-helper").start()
            if (awaitReady(ready, p)) {
                val link = HelperLink(p, java.io.OutputStreamWriter(p.outputStream, Charsets.UTF_8))
                helper = link
                shellForm = i
                Log.i(TAG, "clipboard read at uid 2000 by the helper (form $i)")
                return link
            }
            p.destroy()
            Log.w(TAG, "clip helper did not start with form $i")
        }
        return null
    }

    /** "ready" from [p], or `false` once it has ended (a form this su does not take) or timed out. */
    private fun awaitReady(ready: CountDownLatch, p: java.lang.Process): Boolean {
        val until = System.currentTimeMillis() + HELPER_READY_MS
        while (System.currentTimeMillis() < until) {
            if (ready.await(50, TimeUnit.MILLISECONDS)) return true
            if (!p.isAlive) return ready.count == 0L
        }
        return false
    }

    /** Watches the helper: when it ends, it is started again while a callback wants clips. */
    private fun superviseHelper(reader: ClipReader.Helper, first: HelperLink) {
        Thread(sup@{
            var link: HelperLink? = first
            var backoff = HELPER_BACKOFF_MS
            while (true) {
                if (link != null) {
                    val started = System.currentTimeMillis()
                    val code = runCatching { link.process.waitFor() }.getOrDefault(-1)
                    if (helper === link) helper = null
                    helperAcks.values.forEach { it.complete(false) }
                    if (System.currentTimeMillis() - started > 60_000L) backoff = HELPER_BACKOFF_MS
                    Log.w(TAG, "clip helper ended ($code)")
                }
                synchronized(this@LumeShellService) {
                    if (clipCallback == null) {
                        // Nobody wants clips: off, and the next start launches it again.
                        clipListenerRegistered = false
                        return@sup
                    }
                }
                Thread.sleep(backoff)
                backoff = (backoff * 2).coerceAtMost(60_000L)
                link = runCatching { launchHelper(reader) }.getOrNull()
            }
        }, "lume-clip-helper-watch").start()
    }

    /** A change read in this process (uid 2000 only). */
    private fun onLocalClip(read: () -> ClipData?) {
        val msg = runCatching { read()?.let(ClipHelperMain::describe) }.getOrNull() ?: return
        onLocalClip(msg)
    }

    /** A change, as [ClipHelperMain.describe] puts it: sent to the app unless [ClipFilter] drops it. */
    private fun onLocalClip(msg: JSONObject) {
        val cb = clipCallback ?: return
        runCatching {
            when (val out = clipFilter.decide(msg, System.currentTimeMillis())) {
                is ClipFilter.Out.Text -> cb.onLocalTextClip(out.text, out.hash, false)
                is ClipFilter.Out.Image -> cb.onLocalImageClip(out.uri, out.mime)
                is ClipFilter.Out.Secret -> cb.onLocalSecretClip()
                is ClipFilter.Out.Skip -> {}
            }
        }
    }

    /** The output of [command], through a pipe, at most [ClipLimits.MAX_IMAGE_BYTES] + 1 bytes. */
    private fun pipeFrom(command: List<String>): ParcelFileDescriptor? {
        val p = runCatching { ProcessBuilder(command).start() }.getOrNull() ?: return null
        val (r, w) = ParcelFileDescriptor.createPipe()
        Thread({
            try {
                p.outputStream.close()
                ParcelFileDescriptor.AutoCloseOutputStream(w).use { out ->
                    p.inputStream.use { input ->
                        val buf = ByteArray(65_536)
                        var left = ClipLimits.MAX_IMAGE_BYTES + 1
                        while (left > 0) {
                            val n = input.read(buf, 0, minOf(buf.size, left))
                            if (n <= 0) break
                            out.write(buf, 0, n)
                            left -= n
                        }
                    }
                }
            } catch (_: Throwable) {
            } finally {
                runCatching { p.errorStream.close() }
                if (!runCatching { p.waitFor(5, TimeUnit.SECONDS) }.getOrDefault(false)) p.destroy()
            }
        }, "lume-content-read").start()
        return r
    }

    /** The provider's own descriptor for [uriStr], opened as com.android.shell (uid 2000 only). */
    private fun openUriProvider(uriStr: String): ParcelFileDescriptor {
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
                    (m.invoke(provider, *args) as? ParcelFileDescriptor)?.let { return it }
                } catch (e: Throwable) {
                    last = e
                }
            }
            throw last ?: NoSuchMethodException("openFile")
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

    companion object {
        private const val TAG = "LumeShell"
        private const val SHELL_PKG = ShellClipboard.SHELL_PKG
        private const val HID_TOOL = "/system/bin/hid"
        private const val APP_LABEL = ClipLimits.APP_LABEL
        private const val HELPER_READY_MS = 6_000L
        private const val HELPER_ACK_MS = 2_000L
        private const val HELPER_BACKOFF_MS = 2_000L
    }
}
