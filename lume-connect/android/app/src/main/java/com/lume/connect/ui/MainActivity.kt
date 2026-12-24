package com.lume.connect.ui

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.lume.brand.Lume
import com.lume.brand.LumeTheme
import com.lume.connect.BuildConfig
import com.lume.connect.LumeApp
import com.lume.connect.health.HealthCheckItem
import com.lume.connect.service.LumeForegroundService
import com.lume.connect.shizuku.ShizukuStatus
import com.lume.connect.sidecar.SidecarActivity
import com.lume.connect.universal.DragToComputer
import com.lume.connect.universal.R as UniversalR
import com.lume.routines.ui.BlurPanelActivity

class MainActivity : ComponentActivity() {
    private val model by viewModels<LumeModel>()
    private val askRadio = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        (application as LumeApp).universal.radioAllowed()
    }
    private val askNotifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) { model.checkHealth() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (BuildConfig.APPLICATION_ID == "com.lume.connect") {
            LumeForegroundService.ensureRunning(this)
        }
        if (savedInstanceState == null) follow(intent)
        val act = Actions()
        setContent {
            val ui by model.ui.collectAsStateWithLifecycle()
            LumeTheme {
                DragToComputerAsk(act::allowDrag)
                LumeShell(ui, act)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        follow(intent)
    }

    override fun onResume() {
        super.onResume()
        model.resumed()
    }

    /** The panel's way to the health page. */
    private fun follow(intent: Intent?) {
        if (intent?.getStringExtra(BlurPanelActivity.EXTRA_PAGE) == BlurPanelActivity.PAGE_HEALTH) model.open(Page.HEALTH)
    }

    /** The model's, and what needs an activity: other apps' screens and permissions. */
    private inner class Actions : LumeActions {
        override val routines get() = model.routinesModel
        override fun tab(tab: Tab) = model.tab(tab)
        override fun open(page: Page) = model.open(page)
        override fun back() = model.back()
        override fun reconnect() = model.reconnect()
        override fun clipSync(on: Boolean) = model.clipSync(on)
        override fun sidecar(to: SidecarUi) = model.sidecar(to)
        override fun moveHeadset(to: String) = model.moveHeadset(to)
        override fun checkHealth() = model.checkHealth()
        override fun repair() = model.repair()
        override fun form(to: com.lume.connect.connection.LumeConfig) = model.form(to)
        override fun saveForm() = model.saveForm()
        override fun console(command: String) = model.console(command)
        override fun runConsole() = model.runConsole()

        override fun allowPointer() {
            runCatching { startActivity(com.lume.connect.remote.PointerService.settingsIntent(this@MainActivity)) }
        }

        override fun allowRadio() = askRadio.launch(Manifest.permission.BLUETOOTH_CONNECT)

        override fun allowDrag() {
            runCatching { startActivity(DragToComputer.settingsIntent(this@MainActivity)) }
        }

        // The paired token and hosts are the Sidecar's own (SidecarTargets): none of them in the intent.
        override fun startSidecar() {
            val s = model.ui.value.sidecar
            SidecarActivity.launch(context = this@MainActivity, mode = s.mode, placement = s.placement)
        }

        override fun fix(item: HealthCheckItem) {
            when (item.id) {
                "shizuku" -> {
                    val shizuku = (application as LumeApp).shizukuManager
                    if (shizuku.refreshStatus() == ShizukuStatus.NEEDS_PERMISSION) shizuku.requestPermission()
                    else packageManager.getLaunchIntentForPackage("moe.shizuku.privileged.api")?.let { startActivity(it) }
                }
                "notif" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    askNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
                }
                "overlay" -> allowDrag()
                "battery" -> runCatching {
                    startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")))
                }
            }
        }
    }
}

/**
 * Asks once, on the app's own screen, for "Display over other apps", saying what it is for
 * (dragging files from this device to the computer). Either answer is final here; the home's
 * Universal Control tile and the health page keep the way to it.
 */
@Composable
private fun DragToComputerAsk(onAllow: () -> Unit) {
    val ctx = LocalContext.current
    val c = Lume.colors
    var show by remember { mutableStateOf(DragToComputer.shouldAsk(ctx)) }
    if (!show) return
    fun answered() {
        DragToComputer.asked(ctx)
        show = false
    }
    AlertDialog(
        onDismissRequest = ::answered,
        containerColor = c.card,
        title = { Text(stringResource(UniversalR.string.universal_overlay_title), color = c.fg, fontSize = 20.sp, fontWeight = FontWeight.SemiBold) },
        text = { Text(stringResource(UniversalR.string.universal_overlay_why), color = c.sub, fontSize = 14.sp, lineHeight = 20.sp) },
        confirmButton = {
            TextButton({ answered(); onAllow() }) { Text(stringResource(UniversalR.string.universal_overlay_allow), color = c.accent) }
        },
        dismissButton = {
            TextButton(::answered) { Text(stringResource(UniversalR.string.universal_overlay_later), color = c.sub) }
        },
    )
}
