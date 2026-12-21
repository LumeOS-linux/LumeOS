package com.lume.connect.shizuku

import android.content.ComponentName
import android.content.Context
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.IBinder
import com.lume.connect.BuildConfig
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import rikka.shizuku.Shizuku

enum class ShizukuStatus {
    NOT_INSTALLED_OR_STOPPED,
    NEEDS_PERMISSION,
    READY
}

class ShizukuManager(private val context: Context) {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val bindMutex = Mutex()

    private val _status = MutableStateFlow(checkStatus())
    val status: StateFlow<ShizukuStatus> = _status.asStateFlow()

    private val _clipboardMonitorActive = MutableStateFlow(false)
    val clipboardMonitorActive: StateFlow<Boolean> = _clipboardMonitorActive.asStateFlow()

    @Volatile
    private var boundService: ILumeShellService? = null

    @Volatile
    private var clipCallback: ILumeClipboardCallback? = null

    private val userServiceArgs by lazy {
        Shizuku.UserServiceArgs(ComponentName(context, LumeShellService::class.java))
            .daemon(true)
            .processNameSuffix("lumeshell")
            .debuggable(BuildConfig.DEBUG)
            .version(BuildConfig.VERSION_CODE)
    }

    private val binderReceivedListener = Shizuku.OnBinderReceivedListener {
        refreshStatus()
        if (_status.value == ShizukuStatus.READY) {
            scope.launch { ensureBound() }
        }
    }

    private val binderDeadListener = Shizuku.OnBinderDeadListener {
        boundService = null
        _clipboardMonitorActive.value = false
        refreshStatus()
    }

    private val permissionResultListener = Shizuku.OnRequestPermissionResultListener { reqCode, result ->
        if (reqCode == SHIZUKU_REQ_CODE) {
            refreshStatus()
            if (result == PackageManager.PERMISSION_GRANTED) {
                scope.launch { ensureBound() }
            }
        }
    }

    fun init() {
        Shizuku.addBinderReceivedListenerSticky(binderReceivedListener)
        Shizuku.addBinderDeadListener(binderDeadListener)
        Shizuku.addRequestPermissionResultListener(permissionResultListener)
        refreshStatus()
    }

    fun checkStatus(): ShizukuStatus {
        return try {
            if (!Shizuku.pingBinder()) {
                ShizukuStatus.NOT_INSTALLED_OR_STOPPED
            } else if (Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED) {
                ShizukuStatus.READY
            } else {
                ShizukuStatus.NEEDS_PERMISSION
            }
        } catch (_: Throwable) {
            ShizukuStatus.NOT_INSTALLED_OR_STOPPED
        }
    }

    fun refreshStatus(): ShizukuStatus {
        val st = checkStatus()
        _status.value = st
        return st
    }

    fun requestPermission() {
        try {
            if (Shizuku.pingBinder() && Shizuku.checkSelfPermission() != PackageManager.PERMISSION_GRANTED) {
                Shizuku.requestPermission(SHIZUKU_REQ_CODE)
            }
        } catch (_: Throwable) {
        }
    }

    suspend fun ensureBound(timeoutMs: Long = 8_000L): Result<ILumeShellService> = bindMutex.withLock {
        val existing = boundService
        if (existing != null && existing.asBinder().isBinderAlive) {
            return Result.success(existing)
        }
        if (refreshStatus() != ShizukuStatus.READY) {
            return Result.failure(IllegalStateException("Shizuku is not ready (${_status.value})"))
        }

        val deferred = CompletableDeferred<ILumeShellService?>()
        val connection = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
                val svc = ILumeShellService.Stub.asInterface(binder)
                boundService = svc
                clipCallback?.let { cb ->
                    runCatching {
                        _clipboardMonitorActive.value = svc?.startClipboardMonitor(cb) == true
                    }
                }
                if (!deferred.isCompleted) deferred.complete(svc)
            }

            override fun onServiceDisconnected(name: ComponentName?) {
                boundService = null
                _clipboardMonitorActive.value = false
            }
        }

        try {
            Shizuku.bindUserService(userServiceArgs, connection)
        } catch (t: Throwable) {
            return Result.failure(t)
        }

        val svc = withTimeoutOrNull(timeoutMs) { deferred.await() }
        if (svc == null) {
            Result.failure(IllegalStateException("Timeout connecting to LumeShellService"))
        } else {
            Result.success(svc)
        }
    }

    suspend fun exec(command: String): Result<String> = withContext(Dispatchers.IO) {
        ensureBound().mapCatching { it.exec(command) }
    }

    suspend fun attachClipboardCallback(cb: ILumeClipboardCallback): Result<Boolean> =
        withContext(Dispatchers.IO) {
            clipCallback = cb
            ensureBound().mapCatching { svc ->
                val ok = svc.startClipboardMonitor(cb)
                _clipboardMonitorActive.value = ok
                ok
            }
        }

    suspend fun setClipboardText(text: String, secret: Boolean): Result<Boolean> =
        withContext(Dispatchers.IO) {
            ensureBound().mapCatching { it.setClipboardText(text, secret) }
        }

    /** The bytes of a copied image, read at uid 2000 by the service; fails over [ClipLimits.MAX_IMAGE_BYTES]. */
    suspend fun readContentUri(uriString: String): Result<ByteArray> =
        withContext(Dispatchers.IO) {
            ensureBound().mapCatching { svc ->
                val pfd = svc.openContentUri(uriString) ?: error("cannot open $uriString")
                android.os.ParcelFileDescriptor.AutoCloseInputStream(pfd).use {
                    ClipLimits.readCapped(it, ClipLimits.MAX_IMAGE_BYTES)
                } ?: error("over ${ClipLimits.MAX_IMAGE_BYTES} bytes")
            }
        }

    suspend fun btListJson(): Result<String> = withContext(Dispatchers.IO) {
        ensureBound().mapCatching { it.btListJson() }
    }

    suspend fun btOpJson(
        op: String,
        mac: String,
        waitMs: Int = 8000,
        rounds: Int = 3,
        strongMs: Int = 0,
        hold: Boolean = false
    ): Result<String> = withContext(Dispatchers.IO) {
        ensureBound().mapCatching { it.btOpJson(op, mac, waitMs, rounds, strongMs, hold) }
    }

    suspend fun readPhoneStatusJson(): Result<String> = withContext(Dispatchers.IO) {
        ensureBound().mapCatching { it.readPhoneStatusJson() }
    }

    /** Repairs a satellite app's permissions & Doze whitelist using Lume Connect's uid=2000 daemon. */
    suspend fun repairSatelliteApp(packageName: String, permissions: List<String>): Result<String> {
        val safePkg = packageName.replace(Regex("[^a-zA-Z0-9._]"), "")
        if (safePkg.isEmpty()) return Result.failure(IllegalArgumentException("invalid package"))
        val cmds = mutableListOf(
            "dumpsys deviceidle whitelist +$safePkg",
            "cmd appops set $safePkg RUN_ANY_IN_BACKGROUND allow"
        )
        for (perm in permissions) {
            val safePerm = perm.replace(Regex("[^a-zA-Z0-9._]"), "")
            if (safePerm.isNotEmpty()) {
                cmds += "pm grant $safePkg $safePerm 2>/dev/null || true"
            }
        }
        return exec(cmds.joinToString(" && "))
    }

    /** One-tap central auto-repair for Lume Connect AND installed satellite apps. */
    suspend fun autoFixAll(): Result<String> {
        val pkg = context.packageName
        val pm = context.packageManager
        val installed = { p: String ->
            runCatching { pm.getPackageInfo(p, 0); true }.getOrDefault(false)
        }

        val cmds = mutableListOf(
            "pm grant $pkg android.permission.POST_NOTIFICATIONS 2>/dev/null || true",
            "pm grant $pkg android.permission.WRITE_SECURE_SETTINGS 2>/dev/null || true",
            "dumpsys deviceidle whitelist +$pkg",
            "cmd appops set $pkg MANAGE_EXTERNAL_STORAGE allow 2>/dev/null || true",
            "cmd appops set $pkg RUN_ANY_IN_BACKGROUND allow 2>/dev/null || true"
        )

        // Satellite: Lume Routines / Widgets
        if (installed("com.lume.widgets")) {
            cmds += "dumpsys deviceidle whitelist +com.lume.widgets"
            cmds += "cmd appops set com.lume.widgets RUN_ANY_IN_BACKGROUND allow 2>/dev/null || true"
        }

        return exec(cmds.joinToString(" && "))
    }

    companion object {
        private const val SHIZUKU_REQ_CODE = 8201
    }
}
