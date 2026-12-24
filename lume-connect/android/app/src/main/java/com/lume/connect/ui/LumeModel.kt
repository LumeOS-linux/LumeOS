package com.lume.connect.ui

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.lume.connect.LumeApp
import com.lume.connect.connection.LumeConfig
import com.lume.connect.sidecar.SidecarTransport
import com.lume.connect.universal.DragToComputer
import com.lume.routines.routines
import com.lume.routines.ui.RoutinesModel
import com.lume.routines.ui.RoutinesUi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

/**
 * The app's state across rotations. What the user typed (the token among it) stays in the
 * process: nothing here goes to the saved instance state.
 */
class LumeModel(application: Application) : AndroidViewModel(application) {
    private val app = application as LumeApp
    private val runtime = application.routines
    private val local = MutableStateFlow(LumeUi(form = app.settings.load()).let { it.copy(clipSync = it.form.clipSyncEnabled) })
    private var checking: Job? = null

    val routinesModel = RoutinesModel(application, runtime, viewModelScope) { open(Page.HEALTH) }

    private val routinesUi = combine(
        runtime.store.state, runtime.handover.state, runtime.handover.oldAppInstalled, routinesModel.now, ::RoutinesUi,
    )

    val ui: StateFlow<LumeUi> = combine(
        local, app.connectionManager.connectionState, app.connectionManager.clipHistory,
        SidecarTransport.state, routinesUi,
    ) { l, conn, clips, transport, routines ->
        l.copy(
            conn = conn,
            clips = clips,
            sidecar = l.sidecar.copy(transport = transport.choice),
            headset = l.headset.copy(with = headsetPlace(conn.headsetWith)),
            routines = routines,
        )
    }.stateIn(viewModelScope, SharingStarted.Eagerly, local.value)

    init {
        viewModelScope.launch { app.universal.state.collect { u -> local.update { it.copy(universal = u) } } }
        // The choice kept on this device, also one the desktop sent while the app was closed.
        SidecarTransport.load(application)
        // The health depends on the shell, the link and the old app: looked at again when one changes.
        viewModelScope.launch {
            val handover = app.routines.handover
            combine(
                app.shizukuManager.status, app.connectionManager.connectionState.map { it.connected },
                handover.state, handover.oldAppInstalled,
            ) { shell, linked, state, old -> listOf(shell, linked, state, old) }.distinctUntilChanged()
                .collect { checkHealth() }
        }
    }

    /** Back on screen: permissions and the system may have changed meanwhile. */
    fun resumed() {
        local.update { it.copy(dragAllowed = DragToComputer.allowed(app), clipSync = app.settings.load().clipSyncEnabled) }
        checkHealth()
        routinesModel.refresh()
    }

    fun tab(tab: Tab) {
        local.update { it.copy(tab = tab, page = null) }
        if (tab == Tab.ROUTINES) routinesModel.refresh()
    }

    fun open(page: Page) {
        // The desktop can write these too (ProvisionReceiver): read when the page opens.
        val form = if (page == Page.CONNECTION) app.settings.load() else null
        local.update { it.copy(page = page, form = form ?: it.form, formSaved = false, repairResult = null) }
        if (page == Page.HEALTH) checkHealth()
    }

    fun back() = local.update { if (it.page != null) it.copy(page = null) else it.copy(tab = Tab.HOME) }

    fun reconnect() = app.connectionManager.restart()

    fun clipSync(on: Boolean) {
        app.settings.save(app.settings.load().copy(clipSyncEnabled = on))
        local.update { it.copy(clipSync = on) }
    }

    fun sidecar(to: SidecarUi) {
        if (to.transport != ui.value.sidecar.transport) SidecarTransport.choose(app, to.transport)
        local.update { it.copy(sidecar = to) }
    }

    fun moveHeadset(to: String) {
        if (local.value.headset.movingTo != null) return
        local.update { it.copy(headset = HeadsetUi(movingTo = to)) }
        viewModelScope.launch {
            val res = runCatching { JSONObject(app.connectionManager.switchHeadset(to)) }.getOrNull()
            val error = if (res?.optBoolean("ok") == true) null else when (res?.optString("error")) {
                "offline" -> "Sem conexão com o computador"
                "timeout" -> "O computador não respondeu"
                else -> "Não deu para passar para o ${placeName(to)}"
            }
            local.update { it.copy(headset = HeadsetUi(error = error)) }
        }
    }

    fun pauseUniversal(on: Boolean) = app.universal.pause(on)

    fun checkHealth() {
        checking?.cancel()
        checking = viewModelScope.launch {
            val report = withContext(Dispatchers.IO) { app.healthChecker.evaluate() }
            local.update { it.copy(health = report) }
        }
    }

    fun repair() {
        if (local.value.repairing) return
        local.update { it.copy(repairing = true, repairResult = null) }
        viewModelScope.launch {
            val res = app.shizukuManager.autoFixAll()
            local.update {
                it.copy(
                    repairing = false,
                    repairResult = if (res.isSuccess) "Correções aplicadas." else "Não deu para corrigir: ${res.exceptionOrNull()?.message}",
                )
            }
            checkHealth()
        }
    }

    fun form(to: LumeConfig) = local.update { it.copy(form = to, formSaved = false) }

    fun saveForm() {
        val now = app.settings.load()
        app.settings.save(local.value.form.copy(clipSyncEnabled = now.clipSyncEnabled))
        app.connectionManager.restart()
        local.update { it.copy(form = app.settings.load(), formSaved = true) }
    }

    fun console(command: String) = local.update { it.copy(console = it.console.copy(command = command)) }

    fun runConsole() {
        val con = local.value.console
        if (con.running || con.command.isBlank()) return
        local.update { it.copy(console = con.copy(running = true)) }
        viewModelScope.launch {
            val out = app.shizukuManager.exec(con.command).getOrElse { "Falhou: ${it.message}" }
            local.update { it.copy(console = it.console.copy(output = out, running = false)) }
        }
    }
}
