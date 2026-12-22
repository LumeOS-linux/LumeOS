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
import com.lume.routines.migration.Handover
import com.lume.routines.migration.HandoverState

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
    private val connection: LumeConnectionManager,
    private val handover: Handover
) {
    fun evaluate(): SystemHealthReport {
        val items = mutableListOf<HealthCheckItem>()
        val shizukuStatus = shizuku.refreshStatus()

        // 1. Shizuku uid=2000 daemon
        items += HealthCheckItem(
            id = "shizuku",
            title = "Shizuku",
            detail = when (shizukuStatus) {
                ShizukuStatus.READY -> "Conectado e autorizado"
                ShizukuStatus.NEEDS_PERMISSION -> "Em execução, falta autorizar o Lume"
                ShizukuStatus.NOT_INSTALLED_OR_STOPPED -> "Parado: abra o app e toque em Iniciar"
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
            title = "Notificações",
            detail = if (hasNotif) "Permitidas" else "O Lume precisa delas para ficar ativo",
            state = if (hasNotif) CheckState.OK else CheckState.ERROR,
            actionLabel = if (hasNotif) null else "Permitir"
        )

        // 3. Battery optimization (One UI Doze whitelist)
        val pm = context.getSystemService(Context.POWER_SERVICE) as PowerManager
        val batteryExempt = pm.isIgnoringBatteryOptimizations(context.packageName)
        items += HealthCheckItem(
            id = "battery",
            title = "Bateria",
            detail = if (batteryExempt) "Sem restrição em segundo plano" else "O sistema pode derrubar a conexão em segundo plano",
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
            title = "Configurações do sistema",
            detail = if (hasWss) "Permitidas" else "Falta permissão: use Corrigir tudo",
            state = if (hasWss) CheckState.OK else CheckState.WARN
        )

        // 5. Storage access
        val hasStorage = Environment.isExternalStorageManager()
        items += HealthCheckItem(
            id = "storage",
            title = "Arquivos",
            detail = if (hasStorage) "Acesso liberado" else "Falta acesso: papel de parede e arquivos não funcionam",
            state = if (hasStorage) CheckState.OK else CheckState.WARN
        )

        // 6. Background Clipboard monitor
        val clipOk = shizuku.clipboardMonitorActive.value
        items += HealthCheckItem(
            id = "clipsync",
            title = "Área de transferência",
            detail = if (clipOk) "Acompanhando texto e imagens" else "Aguardando o Shizuku",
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
            title = "Computador",
            detail = if (connState.connected) "Conectado (${connState.transport}), ${connState.onlineDevices.size} aparelho(s)" else connState.statusLabel,
            state = if (connState.connected) CheckState.OK else CheckState.WARN
        )

        // 8. The old routines app (com.lume.widgets), while it is still on the device
        if (handover.oldAppInstalled.value) {
            val waiting = handover.state.value == HandoverState.WAITING
            items += HealthCheckItem(
                id = "old_routines",
                title = "Rotinas no app antigo",
                detail = if (waiting) "Ainda no Lume Routines: atualize-o para trazê-las"
                else "Já estão no Lume: o Lume Routines pode ser desinstalado",
                state = if (waiting) CheckState.WARN else CheckState.OK
            )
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
