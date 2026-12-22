package com.lume.connect.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.brand.Lume
import com.lume.brand.LumeButton
import com.lume.brand.LumeCard
import com.lume.brand.LumeColumns
import com.lume.brand.LumeDivider
import com.lume.brand.LumeRow
import com.lume.brand.LumeScreen
import com.lume.brand.LumeSection
import com.lume.connect.health.CheckState
import com.lume.connect.health.HealthCheckItem
import com.lume.connect.shizuku.ShizukuStatus

@Composable
internal fun HealthPage(ui: LumeUi, act: LumeActions, wide: Boolean) {
    val c = Lume.colors
    val report = ui.health
    val clipboard = LocalClipboardManager.current
    LumeScreen("Saúde do sistema", wide, act::back) {
        LumeColumns(
            wide,
            first = {
                LumeCard {
                    LumeRow(
                        if (report == null) "Conferindo…" else if (report.allCriticalOk) "O essencial está certo" else "Precisa de atenção",
                        report?.let { r -> "${r.items.count { it.state == CheckState.OK }} de ${r.items.size} itens em ordem" },
                        LumeSection.HEALTH,
                    )
                    Spacer(Modifier.height(14.dp))
                    LumeButton(
                        if (ui.repairing) "Corrigindo…" else "Corrigir tudo", act::repair,
                        enabled = !ui.repairing && report?.shizukuStatus == ShizukuStatus.READY,
                    )
                    val note = ui.repairResult
                        ?: "Precisa do Shizuku ligado e autorizado.".takeIf { report != null && report.shizukuStatus != ShizukuStatus.READY }
                    if (note != null) {
                        Text(note, Modifier.padding(top = 10.dp, start = 4.dp), fontSize = 13.sp, lineHeight = 18.sp, color = c.sub)
                    }
                    Spacer(Modifier.height(8.dp))
                    LumeButton("Conferir de novo", act::checkHealth, quiet = true)
                }
                if (report != null && wide) AdbCard(report.adbSetupCommand) { clipboard.setText(AnnotatedString(report.adbSetupCommand)) }
            },
            second = {
                if (report != null) {
                    LumeCard {
                        report.items.forEachIndexed { i, item ->
                            if (i > 0) LumeDivider()
                            HealthRow(item) { act.fix(item) }
                        }
                    }
                    if (!wide) AdbCard(report.adbSetupCommand) { clipboard.setText(AnnotatedString(report.adbSetupCommand)) }
                }
            },
        )
    }
}

@Composable
private fun HealthRow(item: HealthCheckItem, onFix: () -> Unit) {
    val c = Lume.colors
    val (color, word) = when (item.state) {
        CheckState.OK -> c.ok to "Certo"
        CheckState.WARN -> c.warn to "Atenção"
        CheckState.ERROR -> c.danger to "Falta"
    }
    Column {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Box(Modifier.size(10.dp).background(color, CircleShape).semantics { contentDescription = word })
            LumeRow(item.title, item.detail, modifier = Modifier.weight(1f))
        }
        item.actionLabel?.let { label ->
            Box(
                Modifier
                    .padding(start = 10.dp)
                    .clip(CircleShape)
                    .clickable(role = Role.Button, onClick = onFix)
                    .heightIn(min = 48.dp)
                    .padding(horizontal = 12.dp),
                contentAlignment = Alignment.CenterStart,
            ) { Text(label, fontSize = 14.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold, color = c.accent) }
        }
    }
}

@Composable
private fun AdbCard(command: String, onCopy: () -> Unit) = LumeCard {
    val c = Lume.colors
    LumeRow("Corrigir pelo computador", "Com o aparelho ligado por ADB", LumeSection.ADB)
    Text(
        command, Modifier.fillMaxWidth().padding(vertical = 12.dp),
        fontFamily = FontFamily.Monospace, fontSize = 12.sp, lineHeight = 17.sp, color = c.sub,
    )
    LumeButton("Copiar comando", onCopy, quiet = true)
}
