package com.lume.connect.ui

import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import com.lume.brand.LumeTheme
import com.lume.connect.connection.ClipLogItem
import com.lume.connect.connection.ConnectionUiState
import com.lume.connect.connection.LumeConfig
import com.lume.connect.connection.OnlinePeer
import com.lume.connect.health.CheckState
import com.lume.connect.health.HealthCheckItem
import com.lume.connect.health.SystemHealthReport
import com.lume.connect.shizuku.ShizukuStatus
import com.lume.routines.automation.AdbWifiState
import com.lume.routines.automation.AnimScales
import com.lume.routines.automation.DisplayState
import com.lume.routines.automation.RoutinesPrefs
import com.lume.routines.migration.HandoverState
import com.lume.routines.ui.AnimTypeSheet
import com.lume.routines.ui.PanelSheet
import com.lume.routines.ui.Readings
import com.lume.routines.ui.RoutinesActions
import com.lume.routines.ui.RoutinesUi

/**
 * Debug builds only: the app's own screens over sample data, with no Shizuku and no computer.
 * adb shell am start -n com.lume.connect/.ui.GalleryActivity
 *   --es tab home|routines|settings  --es page clipboard|health|connection|console|panel|anim
 *   --es state ok|off|waiting|done|loading  --ez dark true  --ez wide true
 */
class GalleryActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val night = resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK ==
            android.content.res.Configuration.UI_MODE_NIGHT_YES
        val dark = intent.getBooleanExtra("dark", night)
        val bars = if (dark) SystemBarStyle.dark(Color.TRANSPARENT) else SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
        enableEdgeToEdge(bars, bars)
        val wide = if (intent.hasExtra("wide")) intent.getBooleanExtra("wide", false) else null
        val page = intent.getStringExtra("page").orEmpty()
        val start = sample(intent.getStringExtra("state") ?: "ok").copy(
            tab = Tab.entries.firstOrNull { it.name.equals(intent.getStringExtra("tab"), true) } ?: Tab.HOME,
            page = Page.entries.firstOrNull { it.name.equals(page, true) },
        )
        setContent {
            var ui by remember { mutableStateOf(start) }
            val act = object : LumeActions {
                override val routines = object : RoutinesActions {
                    fun set(f: (RoutinesPrefs) -> RoutinesPrefs) { ui = ui.copy(routines = ui.routines.copy(prefs = f(ui.routines.prefs))) }
                    override fun airplane(on: Boolean) = set { it.copy(airplaneOnScreenOff = on) }
                    override fun powerSave(on: Boolean) = set { it.copy(powerSaveOnScreenOff = on) }
                    override fun autoAnimations(on: Boolean) = set { it.copy(autoAnimationsInApp = on) }
                    override fun themeWallpaper(on: Boolean) = set { it.copy(themeWallpaperEnabled = on) }
                    override fun animTarget(target: String) = set { it.copy(animTarget = target) }
                    override fun openHealth() = open(Page.HEALTH)
                }
                override fun tab(tab: Tab) { ui = ui.copy(tab = tab, page = null) }
                override fun open(page: Page) { ui = ui.copy(page = page) }
                override fun back() { ui = if (ui.page != null) ui.copy(page = null) else ui.copy(tab = Tab.HOME) }
                override fun clipSync(on: Boolean) { ui = ui.copy(clipSync = on) }
                override fun sidecar(to: SidecarUi) { ui = ui.copy(sidecar = to) }
                override fun moveHeadset(to: String) { ui = ui.copy(headset = HeadsetUi(with = to)) }
                override fun form(to: LumeConfig) { ui = ui.copy(form = to) }
                override fun console(command: String) { ui = ui.copy(console = ui.console.copy(command = command)) }
            }
            LumeTheme(dark) {
                when (page) {
                    "panel" -> PanelSheet(ui.routines, act.routines, ::finish)
                    "anim" -> AnimTypeSheet("animator", ui.routines.now.scales, ::finish) {}
                    else -> LumeShell(ui, act, wide)
                }
            }
        }
    }

    private fun sample(state: String): LumeUi {
        val off = state == "off"
        val items = listOf(
            HealthCheckItem("shizuku", "Shizuku", if (off) "Parado: abra o app e toque em Iniciar" else "Conectado e autorizado", if (off) CheckState.ERROR else CheckState.OK, if (off) "Abrir Shizuku" else null),
            HealthCheckItem("notif", "Notificações", "Permitidas", CheckState.OK),
            HealthCheckItem("battery", "Bateria", if (off) "O sistema pode derrubar a conexão" else "Fora da suspensão profunda", if (off) CheckState.WARN else CheckState.OK, if (off) "Isentar" else null),
            HealthCheckItem("overlay", "Arrastar arquivos para o computador", "Permitido", CheckState.OK),
        )
        return LumeUi(
            conn = if (off) ConnectionUiState(statusLabel = "Desconectado")
            else ConnectionUiState(true, "Conectado", "tailscale", listOf(OnlinePeer("pc", "gr08", "desktop"), OnlinePeer("tablet", "Galaxy Tab", "tablet")), "pc"),
            clips = if (off) emptyList() else listOf(
                ClipLogItem("in", "gr08", "Reunião às 15h na sala 2", false),
                ClipLogItem("out", "gr08", "https://lumeos.dev/docs", false),
                ClipLogItem("in", "gr08", "••••••••", true),
            ),
            dragAllowed = !off,
            headset = if (off) HeadsetUi(error = "Sem conexão com o computador") else HeadsetUi("pc"),
            health = if (state == "loading") null else SystemHealthReport(
                items, if (off) ShizukuStatus.NOT_INSTALLED_OR_STOPPED else ShizukuStatus.READY, !off, "adb shell \"pm grant com.lume.connect …\"",
            ),
            form = LumeConfig("phone", "Galaxy S22", "exemplo", "wss://relay.exemplo/ws", "ws://gr08:4780/ws", "", "", true),
            console = ConsoleUi("id", "uid=2000(shell) gid=2000(shell)"),
            routines = RoutinesUi(
                RoutinesPrefs(airplaneOnScreenOff = true, powerSaveOnScreenOff = true, autoAnimationsInApp = true, themeWallpaperEnabled = true),
                when (state) { "waiting" -> HandoverState.WAITING; "done" -> HandoverState.DONE; else -> HandoverState.NOT_NEEDED },
                state == "waiting" || state == "done",
                when (state) {
                    "off" -> Readings(ready = false, loading = false)
                    "loading" -> Readings()
                    else -> Readings(true, false, true, AdbWifiState(false, null), DisplayState(1080, 120), AnimScales(0.5f, 0.5f, 0.3f))
                },
            ),
        )
    }
}
