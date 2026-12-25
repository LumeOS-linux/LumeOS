package com.lume.connect.bridge

import android.app.Service
import android.content.Intent
import android.os.IBinder
import android.os.RemoteCallbackList
import com.lume.connect.LumeApp
import com.lume.connect.routines.RoutinesWire
import com.lume.connect.sdk.ILumeBridge
import com.lume.connect.sdk.ILumeEventCallback
import com.lume.connect.shizuku.ShizukuStatus
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject

/**
 * Signature-guarded AIDL Bridge Service.
 * Allows modular satellite apps (e.g. Lume Routines and other Lume SDK clients)
 * to reuse Lume Connect's single Shizuku uid=2000 daemon and persistent PC connection.
 */
class LumeBridgeService : Service() {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val callbacks = RemoteCallbackList<ILumeEventCallback>()

    private val app: LumeApp
        get() = application as LumeApp

    private val binder = object : ILumeBridge.Stub() {
        override fun getProtocolVersion(): Int = 1

        override fun isPrivilegedReady(): Boolean =
            app.shizukuManager.refreshStatus() == ShizukuStatus.READY

        override fun getConnectionStatusJson(): String =
            app.connectionManager.statusSnapshotJson()

        override fun execShell(command: String): String = runBlocking {
            app.shizukuManager.exec(command).getOrElse { "ERROR: ${it.message}" }
        }

        override fun publishBus(targetDevice: String?, topic: String, payloadJson: String): Boolean =
            // How the routines are, only this app says.
            topic != RoutinesWire.TOPIC && app.connectionManager.publishBus(targetDevice, topic, payloadJson)

        override fun switchHeadset(targetDevice: String): String = runBlocking {
            app.connectionManager.switchHeadset(targetDevice)
        }

        override fun btListJson(): String = runBlocking {
            app.shizukuManager.btListJson().getOrElse {
                JSONObject().put("ok", false).put("error", it.message).toString()
            }
        }

        override fun repairSatelliteApp(packageName: String, permissions: Array<out String>?): String =
            runBlocking {
                app.shizukuManager
                    .repairSatelliteApp(packageName, permissions?.toList().orEmpty())
                    .getOrElse { "ERROR: ${it.message}" }
            }

        override fun registerCallback(callback: ILumeEventCallback?) {
            if (callback != null) callbacks.register(callback)
        }

        override fun unregisterCallback(callback: ILumeEventCallback?) {
            if (callback != null) callbacks.unregister(callback)
        }
    }

    override fun onCreate() {
        super.onCreate()

        scope.launch {
            app.connectionManager.busEvents.collect { ev ->
                val count = callbacks.beginBroadcast()
                try {
                    for (i in 0 until count) {
                        runCatching {
                            callbacks.getBroadcastItem(i)
                                .onBusEvent(ev.fromDevice, ev.topic, ev.payloadJson)
                        }
                    }
                } finally {
                    callbacks.finishBroadcast()
                }
            }
        }

        scope.launch {
            app.connectionManager.connectionState.collectLatest { st ->
                val peers = JSONArray().apply {
                    st.onlineDevices.forEach { p ->
                        put(JSONObject().put("device_id", p.deviceId).put("name", p.name).put("role", p.role))
                    }
                }.toString()
                val stateStr = if (st.connected) "CONNECTED" else "DISCONNECTED"
                val count = callbacks.beginBroadcast()
                try {
                    for (i in 0 until count) {
                        runCatching {
                            callbacks.getBroadcastItem(i)
                                .onConnectionStateChanged(stateStr, st.transport, peers)
                        }
                    }
                } finally {
                    callbacks.finishBroadcast()
                }
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onDestroy() {
        callbacks.kill()
        scope.cancel()
        super.onDestroy()
    }
}
