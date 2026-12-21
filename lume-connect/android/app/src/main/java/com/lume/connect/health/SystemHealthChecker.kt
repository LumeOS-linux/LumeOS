package com.lume.connect.health

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Environment
import android.os.PowerManager
import androidx.core.content.ContextCompat
import com.lume.connect.connection.LumeConnectionManager
import com.lume.connect.shizuku.ShizukuManager
import com.lume.connect.shizuku.ShizukuStatus

enum class CheckState { OK, WARN, ERROR }

data class HealthCheckItem(
    val id: String,
    val title: String,
    val detail: String,
    val state: CheckState,
    val actionLabel: String? = null
)

data class SystemHealthReport(
    val items: List<HealthCheckItem>,
    val shizukuStatus: ShizukuStatus,
    val allCriticalOk: Boolean,
    val adbSetupCommand: String
)

class SystemHealthChecker(
    private val context: Context,
    private val shizuku: ShizukuManager,
    private val connection: LumeConnectionManager
) {
    fun evaluate(): SystemHealthReport {
        val items = mutableListOf<HealthCheckItem>()
        val shizukuStatus = shizuku.refreshStatus()

        // 1. Shizuku uid=2000 daemon
        items += HealthCheckItem(
            id = "shizuku",
            title = "Shizuku (Daemon uid=2000)",
            detail = when (shizukuStatus) {
                ShizukuStatus.READY -> "Conectado e autorizado — alimenta ClipSync, BtCtl e satélites"
                ShizukuStatus.NEEDS_PERMISSION -> "Shizuku rodando, falta autorizar o Lume Connect"
                ShizukuStatus.NOT_INSTALLED_OR_STOPPED -> "Shizuku parado — abra o app e toque em Iniciar"
            },
            state = when (shizukuStatus) {
                ShizukuStatus.READY -> CheckState.OK
                ShizukuStatus.NEEDS_PERMISSION -> CheckState.WARN
                ShizukuStatus.NOT_INSTALLED_OR_STOPPED -> CheckState.ERROR
            },
            actionLabel = when (shizukuStatus) {
                ShizukuStatus.READY -> null
                ShizukuStatus.NEEDS_PERMISSION -> "Autorizar"
                ShizukuStatus.NOT_INSTALLED_OR_STOPPED -> "Abrir Shizuku"
            }
        )

        // 2. Notifications
        val hasNotif = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            true
        }
        items += HealthCheckItem(
            id = "notif",
            title = "Permissão de Notificações",
            detail = if (hasNotif) "Ativa para manter o serviço em segundo plano" else "Necessária para o daemon persistente",
            state = if (hasNotif) CheckState.OK else CheckState.ERROR,
            actionLabel = if (hasNotif) null else "Permitir"
        )

        // 3. Battery optimization (One UI Doze whitelist)
        val pm = context.getSystemService(Context.POWER_SERVICE) as PowerManager
        val batteryExempt = pm.isIgnoringBatteryOptimizations(context.packageName)
        items += HealthCheckItem(
            id = "battery",
            title = "Isenção de Bateria (One UI)",
            detail = if (batteryExempt) "Fora da suspensão profunda" else "One UI pode derrubar a conexão em segundo plano",
            state = if (batteryExempt) CheckState.OK else CheckState.WARN,
            actionLabel = if (batteryExempt) null else "Isentar"
        )

        // 4. WRITE_SECURE_SETTINGS
        val hasWss = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.WRITE_SECURE_SETTINGS
        ) == PackageManager.PERMISSION_GRANTED
        items += HealthCheckItem(
            id = "wss",
            title = "WRITE_SECURE_SETTINGS",
            detail = if (hasWss) "Concedida para auto-reparo e configurações do sistema" else "Recomendada para sobreviver a reboots",
            state = if (hasWss) CheckState.OK else CheckState.WARN
        )

        // 5. Storage access
        val hasStorage = Environment.isExternalStorageManager()
        items += HealthCheckItem(
            id = "storage",
            title = "Acesso a Arquivos (MANAGE_EXTERNAL_STORAGE)",
            detail = if (hasStorage) "Liberado para troca de arquivos com o PC" else "Necessário para leitura/envio de arquivos",
            state = if (hasStorage) CheckState.OK else CheckState.WARN
        )

        // 6. Background Clipboard monitor
        val clipOk = shizuku.clipboardMonitorActive.value
        items += HealthCheckItem(
            id = "clipsync",
            title = "Monitor de Clipboard (IClipboard)",
            detail = if (clipOk) "Ativo no uid=2000 (texto + imagens + senhas)" else "Aguardando Shizuku para escutar em background",
            state = if (clipOk) CheckState.OK else CheckState.WARN
        )

        // 6b. Dragging from the device to the computer (Universal Control): the user's to allow.
        val overlay = com.lume.connect.universal.DragToComputer.allowed(context)
        items += HealthCheckItem(
            id = "overlay",
            title = context.getString(com.lume.connect.universal.R.string.universal_overlay_title),
            detail = context.getString(
                if (overlay) com.lume.connect.universal.R.string.universal_overlay_on
                else com.lume.connect.universal.R.string.universal_overlay_off_detail
            ),
            state = if (overlay) CheckState.OK else CheckState.WARN,
            actionLabel = if (overlay) null
            else context.getString(com.lume.connect.universal.R.string.universal_overlay_allow)
        )

        // 7. Desktop / Relay WebSocket link
        val connState = connection.connectionState.value
        items += HealthCheckItem(
            id = "pc_link",
            title = "Desktop / Relay Connection",
            detail = "${connState.statusLabel} (${connState.transport}) — ${connState.onlineDevices.size} device(s)",
            state = if (connState.connected) CheckState.OK else CheckState.WARN
        )

        // 8. Detected Satellite Apps
        val satellites = listOf(
            "com.lume.widgets" to "Lume Routines"
        )
        for ((pkgName, label) in satellites) {
            val installed = runCatching {
                context.packageManager.getPackageInfo(pkgName, 0)
                true
            }.getOrDefault(false)
            if (installed) {
                val satBattery = pm.isIgnoringBatteryOptimizations(pkgName)
                items += HealthCheckItem(
                    id = "sat_$pkgName",
                    title = "Satellite: $label",
                    detail = if (satBattery) "Installed and exempt from Doze" else "Installed — missing battery exemption",
                    state = if (satBattery) CheckState.OK else CheckState.WARN
                )
            }
        }

        val pkg = context.packageName
        val adbCmd = """adb shell "pm grant $pkg android.permission.WRITE_SECURE_SETTINGS && dumpsys deviceidle whitelist +$pkg && cmd appops set $pkg MANAGE_EXTERNAL_STORAGE allow""""
        val criticalOk = shizukuStatus == ShizukuStatus.READY && hasNotif && batteryExempt

        return SystemHealthReport(
            items = items,
            shizukuStatus = shizukuStatus,
            allCriticalOk = criticalOk,
            adbSetupCommand = adbCmd
        )
    }
}
