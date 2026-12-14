package com.lume.connect.sdk

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.IBinder
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

data class LumeBusEvent(
    val fromDevice: String,
    val topic: String,
    val payloadJson: String
)

data class LumeConnectionSnapshot(
    val state: String,
    val transport: String,
    val onlineDevicesJson: String
)

/**
 * Lightweight AIDL client for modular satellite apps (e.g. Lume Routines and other Lume SDK clients).
 * Requires the satellite APK to be signed with the same release key as `com.lume.connect`
 * (`protectionLevel="signature"`).
 */
class LumeClient(private val context: Context) {

    private val appContext = context.applicationContext
    private val bindMutex = Mutex()

    @Volatile
    private var bridge: ILumeBridge? = null

    private val _bound = MutableStateFlow(false)
    val bound: StateFlow<Boolean> = _bound.asStateFlow()

    private val _busEvents = MutableSharedFlow<LumeBusEvent>(extraBufferCapacity = 64)
    val busEvents: SharedFlow<LumeBusEvent> = _busEvents.asSharedFlow()

    private val _connectionState = MutableStateFlow(
        LumeConnectionSnapshot(state = "DISCONNECTED", transport = "none", onlineDevicesJson = "[]")
    )
    val connectionState: StateFlow<LumeConnectionSnapshot> = _connectionState.asStateFlow()

    private val _hardwareChords = MutableSharedFlow<String>(extraBufferCapacity = 16)
    val hardwareChords: SharedFlow<String> = _hardwareChords.asSharedFlow()

    private val aidlCallback = object : ILumeEventCallback.Stub() {
        override fun onBusEvent(fromDevice: String, topic: String, payloadJson: String) {
            _busEvents.tryEmit(LumeBusEvent(fromDevice, topic, payloadJson))
        }

        override fun onConnectionStateChanged(
            state: String,
            transport: String,
            onlineDevicesJson: String
        ) {
            _connectionState.value = LumeConnectionSnapshot(state, transport, onlineDevicesJson)
        }

        override fun onHardwareChord(chordId: String) {
            _hardwareChords.tryEmit(chordId)
        }
    }

    private var activeConnection: ServiceConnection? = null

    suspend fun connect(timeoutMs: Long = 5_000L): Result<Unit> = bindMutex.withLock {
        if (bridge != null && bridge!!.asBinder().isBinderAlive) {
            return Result.success(Unit)
        }

        val deferred = CompletableDeferred<ILumeBridge?>()
        val conn = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
                val iface = ILumeBridge.Stub.asInterface(service)
                bridge = iface
                _bound.value = iface != null
                runCatching { iface?.registerCallback(aidlCallback) }
                if (!deferred.isCompleted) deferred.complete(iface)
            }

            override fun onServiceDisconnected(name: ComponentName?) {
                bridge = null
                _bound.value = false
            }

            override fun onBindingDied(name: ComponentName?) {
                bridge = null
                _bound.value = false
            }
        }

        val intent = Intent(BRIDGE_ACTION).apply {
            setPackage(CORE_PACKAGE)
        }

        val ok = runCatching {
            appContext.bindService(intent, conn, Context.BIND_AUTO_CREATE)
        }.getOrElse { e ->
            return Result.failure(e)
        }

        if (!ok) {
            return Result.failure(
                IllegalStateException("Could not bind to $CORE_PACKAGE (is it installed with a matching signing key?)")
            )
        }

        activeConnection = conn
        val boundIface = withTimeoutOrNull(timeoutMs) { deferred.await() }
        if (boundIface == null) {
            disconnect()
            Result.failure(IllegalStateException("Timeout connecting to LumeBridgeService"))
        } else {
            Result.success(Unit)
        }
    }

    fun disconnect() {
        val cur = bridge
        bridge = null
        _bound.value = false
        runCatching { cur?.unregisterCallback(aidlCallback) }
        activeConnection?.let { conn ->
            runCatching { appContext.unbindService(conn) }
        }
        activeConnection = null
    }

    private suspend fun requireBridge(): Result<ILumeBridge> {
        val current = bridge
        if (current != null && current.asBinder().isBinderAlive) {
            return Result.success(current)
        }
        val conn = connect()
        if (conn.isFailure) return Result.failure(conn.exceptionOrNull()!!)
        return bridge?.let { Result.success(it) }
            ?: Result.failure(IllegalStateException("LumeBridge unavailable"))
    }

    suspend fun exec(command: String): Result<String> = withContext(Dispatchers.IO) {
        requireBridge().mapCatching { it.execShell(command) }
    }

    suspend fun isPrivilegedReady(): Boolean = withContext(Dispatchers.IO) {
        requireBridge().mapCatching { it.isPrivilegedReady() }.getOrDefault(false)
    }

    suspend fun getConnectionStatusJson(): Result<String> = withContext(Dispatchers.IO) {
        requireBridge().mapCatching { it.getConnectionStatusJson() }
    }

    suspend fun publishBus(
        topic: String,
        payloadJson: String,
        targetDevice: String? = null
    ): Result<Boolean> = withContext(Dispatchers.IO) {
        requireBridge().mapCatching { it.publishBus(targetDevice.orEmpty(), topic, payloadJson) }
    }

    suspend fun switchHeadset(targetDevice: String): Result<String> = withContext(Dispatchers.IO) {
        requireBridge().mapCatching { it.switchHeadset(targetDevice) }
    }

    suspend fun btListJson(): Result<String> = withContext(Dispatchers.IO) {
        requireBridge().mapCatching { it.btListJson() }
    }

    suspend fun repairSelf(permissions: List<String>): Result<String> = withContext(Dispatchers.IO) {
        requireBridge().mapCatching {
            it.repairSatelliteApp(appContext.packageName, permissions.toTypedArray())
        }
    }

    companion object {
        const val CORE_PACKAGE = "com.lume.connect"
        const val BRIDGE_ACTION = "com.lume.connect.action.BRIDGE"
        const val BRIDGE_PERMISSION = "com.lume.connect.permission.BRIDGE"
    }
}
