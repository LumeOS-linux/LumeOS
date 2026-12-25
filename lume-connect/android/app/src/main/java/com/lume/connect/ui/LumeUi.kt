package com.lume.connect.ui

import com.lume.connect.connection.ClipLogItem
import com.lume.connect.connection.ConnectionUiState
import com.lume.connect.connection.LumeConfig
import com.lume.connect.connection.OnlinePeer
import com.lume.connect.health.CheckState
import com.lume.connect.health.HealthCheckItem
import com.lume.connect.health.SystemHealthReport
import com.lume.connect.remote.Inject
import com.lume.connect.remote.UniversalState
import com.lume.connect.sidecar.SidecarTransport
import com.lume.routines.ui.RoutinesActions
import com.lume.routines.ui.RoutinesUi

enum class Tab { HOME, ROUTINES, SETTINGS }

/** A page over a tab; the system's back closes it. */
enum class Page { CLIPBOARD, UNIVERSAL, HEALTH, CONNECTION, CONSOLE }

data class SidecarUi(
    val mode: String = "extend",
    val placement: String = "right",
    val transport: SidecarTransport.Choice = SidecarTransport.Choice.AUTO,
)

/** [with]: where the headset is (pc, phone, tablet), null when nobody said. */
data class HeadsetUi(val with: String? = null, val movingTo: String? = null, val error: String? = null)

data class ConsoleUi(val command: String = "id", val output: String? = null, val running: Boolean = false)

/** All a screen shows: the same screens run on the app's state and on the gallery's sample. */
data class LumeUi(
    val tab: Tab = Tab.HOME,
    val page: Page? = null,
    val conn: ConnectionUiState = ConnectionUiState(),
    val clips: List<ClipLogItem> = emptyList(),
    val clipSync: Boolean = true,
    val dragAllowed: Boolean = false,
    val universal: UniversalState = UniversalState(),
    val sidecar: SidecarUi = SidecarUi(),
    val headset: HeadsetUi = HeadsetUi(),
    /** Null until looked at. */
    val health: SystemHealthReport? = null,
    val repairing: Boolean = false,
    val repairResult: String? = null,
    val form: LumeConfig,
    val formSaved: Boolean = false,
    val console: ConsoleUi = ConsoleUi(),
    val routines: RoutinesUi = RoutinesUi(),
)

interface LumeActions {
    val routines: RoutinesActions
    fun tab(tab: Tab) {}
    fun open(page: Page) {}
    fun back() {}
    fun reconnect() {}
    fun clipSync(on: Boolean) {}
    fun allowDrag() {}
    fun allowPointer() {}
    fun pauseUniversal(on: Boolean) {}
    fun sidecar(to: SidecarUi) {}
    fun startSidecar() {}
    fun moveHeadset(to: String) {}
    fun checkHealth() {}
    fun repair() {}
    fun fix(item: HealthCheckItem) {}
    fun form(to: LumeConfig) {}
    fun saveForm() {}
    fun console(command: String) {}
    fun runConsole() {}
}

internal val ConnectionUiState.desktop: OnlinePeer?
    get() = onlineDevices.firstOrNull { it.role == "desktop" }

/** The road the link really took. */
internal fun transportLabel(transport: String): String = when (transport) {
    "vps" -> "Internet"
    "tailscale" -> "Tailscale"
    "bluetooth" -> "Bluetooth"
    "", "none" -> "Sem conexão"
    else -> transport.replaceFirstChar(Char::uppercase)
}

/** The one of pc, phone and tablet that [raw] names, or null. */
internal fun headsetPlace(raw: String): String? = when (raw.lowercase()) {
    "pc", "desktop" -> "pc"
    "phone" -> "phone"
    "tab", "tablet" -> "tablet"
    else -> null
}

internal fun placeName(place: String): String = when (place) {
    "pc" -> "computador"
    "phone" -> "celular"
    else -> "tablet"
}

internal fun HeadsetUi.say(): String = when {
    movingTo != null -> "Passando para o ${placeName(movingTo)}…"
    error != null -> error
    with != null -> "No ${placeName(with)}"
    else -> "Escolha onde ouvir"
}

internal fun UniversalState.say(): String = when (inject) {
    Inject.HID -> "Mouse e teclado completos"
    Inject.TOUCH -> "Toque e texto"
    Inject.NONE -> "Só pelo cabo"
    Inject.PAUSED -> "Pausado"
}

internal fun SystemHealthReport?.say(): String {
    if (this == null) return "Conferindo…"
    val open = items.count { it.state != CheckState.OK }
    return when {
        open == 0 -> "Tudo certo"
        open == 1 -> "1 item para ver"
        else -> "$open itens para ver"
    }
}

/** "Tablet e Galaxy S22 também na rede", without the desktop. */
internal fun ConnectionUiState.othersLine(): String? {
    val names = onlineDevices.filter { it != desktop }.map { it.name.ifBlank { it.deviceId } }
    return when (names.size) {
        0 -> null
        1 -> "${names[0]} também na rede"
        else -> "${names.dropLast(1).joinToString(", ")} e ${names.last()} também na rede"
    }
}
