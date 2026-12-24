package com.lume.connect

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import com.lume.connect.connection.LumeConnectionManager
import com.lume.connect.connection.LumeSettings
import com.lume.connect.health.SystemHealthChecker
import com.lume.connect.inuse.InUse
import com.lume.connect.inuse.Use
import com.lume.connect.pair.PairFormat
import com.lume.connect.pair.PairRecord
import com.lume.connect.remote.UniversalLink
import com.lume.connect.routines.RoutinesWire
import com.lume.connect.shizuku.ShizukuManager
import com.lume.connect.sidecar.SidecarAsk
import com.lume.connect.shizuku.ShizukuStatus
import com.lume.connect.widget.LumeConnectWidgets
import com.lume.routines.PrivilegedShell
import com.lume.routines.RoutinesHost
import com.lume.routines.RoutinesRuntime
import com.lume.routines.automation.Holder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

class LumeApp : Application(), RoutinesHost {

    private val appScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    lateinit var settings: LumeSettings
        private set
    lateinit var shizukuManager: ShizukuManager
        private set
    lateinit var connectionManager: LumeConnectionManager
        private set
    lateinit var healthChecker: SystemHealthChecker
        private set

    lateinit var sidecarAsk: SidecarAsk
        private set

    lateinit var universal: UniversalLink
        private set

    lateinit var inUse: InUse
        private set

    override lateinit var routines: RoutinesRuntime
        private set

    lateinit var routinesWire: RoutinesWire
        private set

    /** False in a side-by-side dev build: the installed app's routines are the ones that run. */
    val runsRoutines: Boolean = BuildConfig.APPLICATION_ID == "com.lume.connect"

    override fun onCreate() {
        super.onCreate()
        createNotificationChannels()

        settings = LumeSettings(this)
        // The first start after an update decides; whoever needs it sooner decides it sooner.
        appScope.launch { PairRecord.of(this@LumeApp).standing() }
        val isSidecarStandalone = !runsRoutines
        shizukuManager = ShizukuManager(this).apply {
            // Never bind a second Shizuku UserService from a side-by-side dev build,
            // otherwise it fights with the installed production `com.lume.connect` bridge.
            if (!isSidecarStandalone) init()
        }
        sidecarAsk = SidecarAsk(this, appScope)
        universal = UniversalLink(this, settings, shizukuManager)
        connectionManager = LumeConnectionManager(this, settings, shizukuManager, universal)
        inUse = InUse(this).also { it.start(appScope, universal, connectionManager) }
        routines = RoutinesRuntime(
            this, if (runsRoutines) ShizukuShell(shizukuManager) else NoShell,
            inUse.now.map { uses -> uses.map(::holder).toSet() }.stateIn(appScope, SharingStarted.Eagerly, emptySet()),
        )
        routinesWire = RoutinesWire(
            routines.board, System.currentTimeMillis(),
            hasKey = { PairRecord.of(this).forUse(PairFormat.Use.EXEC) != null },
        ) {
            routines.moment.shell.value = routines.controller.isReady()
        }
        healthChecker = SystemHealthChecker(this, shizukuManager, connectionManager, routines.handover)

        if (!isSidecarStandalone) {
            appScope.launch {
                connectionManager.connectionState.collect {
                    LumeConnectWidgets.refreshAll(this@LumeApp)
                }
            }
            appScope.launch {
                val computers = connectionManager.connectionState.map { st ->
                    if (st.connected) st.onlineDevices.filter { it.role == "desktop" }.map { it.deviceId }.toSet() else emptySet()
                }
                val changes = combine(routines.board.changes(routines.handover.state), PairRecord.of(this@LumeApp).changes) { _, _ -> }
                routinesWire.publish(changes, computers) { to, body ->
                    connectionManager.publishBus(to, RoutinesWire.TOPIC, body.toString())
                }
            }
        }
    }

    private fun createNotificationChannels() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val daemon = NotificationChannel(
            CHANNEL_DAEMON,
            "Conexão",
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description = "Mantém o Lume ligado ao computador e as rotinas em dia"
            setShowBadge(false)
        }
        nm.createNotificationChannel(daemon)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_IN_USE, "Em uso pelo computador", NotificationManager.IMPORTANCE_LOW).apply {
                description = "Aparece enquanto o Sidecar ou o Espelho está ativo, com o botão para desativar"
                setShowBadge(false)
            }
        )
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_ASK, "Pedidos do computador", NotificationManager.IMPORTANCE_DEFAULT).apply {
                description = "Pergunta antes de abrir o Sidecar ou de aceitar um endereço novo"
            }
        )
    }

    companion object {
        const val CHANNEL_DAEMON = "lume_daemon"
        const val CHANNEL_IN_USE = "lume_in_use"
        const val CHANNEL_ASK = "lume_ask"
    }
}

private fun holder(use: Use): Holder = when (use) {
    Use.UNIVERSAL -> Holder.UNIVERSAL
    Use.SIDECAR -> Holder.SIDECAR
    Use.MIRROR -> Holder.MIRROR
}

private class ShizukuShell(private val shizuku: ShizukuManager) : PrivilegedShell {
    override suspend fun exec(command: String): Result<String> = shizuku.execChecked(command)
    override suspend fun isReady(): Boolean = shizuku.refreshStatus() == ShizukuStatus.READY
}

private object NoShell : PrivilegedShell {
    override suspend fun exec(command: String): Result<String> =
        Result.failure(IllegalStateException("the routines do not run in a dev build"))
    override suspend fun isReady(): Boolean = false
}
