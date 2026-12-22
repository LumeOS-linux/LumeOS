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

    /** As [exec], with a command that ended in an error as a failure: the service says it in the text. */
    suspend fun execChecked(command: String): Result<String> = exec(command).mapCatching(::checkedOutput)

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

    /** The input of a new `hid -` at uid 2000, or null; blocking. */
    fun openHid(): android.os.ParcelFileDescriptor? = runCatching {
        kotlinx.coroutines.runBlocking { ensureBound() }.getOrThrow().openHid()
    }.getOrNull()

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

    /** Gives this app what it needs and can take by itself. A failure names what was refused. */
    suspend fun autoFixAll(): Result<String> {
        val pkg = context.packageName
        val steps = listOf(
            "notificações" to "pm grant $pkg android.permission.POST_NOTIFICATIONS",
            "configurações do sistema" to "pm grant $pkg android.permission.WRITE_SECURE_SETTINGS",
            "bateria" to "dumpsys deviceidle whitelist +$pkg",
            "arquivos" to "cmd appops set $pkg MANAGE_EXTERNAL_STORAGE allow",
            "segundo plano" to "cmd appops set $pkg RUN_ANY_IN_BACKGROUND allow"
        ).filterNot { (what, _) ->
            what == "notificações" && android.os.Build.VERSION.SDK_INT < android.os.Build.VERSION_CODES.TIRAMISU
        }
        val refused = mutableListOf<String>()
        for ((what, cmd) in steps) {
            val res = execChecked(cmd)
            // Shizuku itself is not there: the rest would only wait for it again.
            if (res.isFailure && refreshStatus() != ShizukuStatus.READY) return res
            if (res.isFailure) refused += what
        }
        return if (refused.isEmpty()) Result.success("")
        else Result.failure(IllegalStateException("não liberado: ${refused.joinToString(", ")}"))
    }

    companion object {
        private const val SHIZUKU_REQ_CODE = 8201

        /** [ILumeShellService.exec]'s text: "EXIT=n" or "ERROR:" at its start when it went wrong. */
        internal fun checkedOutput(out: String): String {
            check(!FAILED.containsMatchIn(out)) { out.take(200) }
            return out
        }

        private val FAILED = Regex("^(EXIT=\\d+(\n|$)|ERROR: )")
    }
}
