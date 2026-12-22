package com.lume.connect.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.brand.Chevron
import com.lume.brand.Lume
import com.lume.brand.LumeButton
import com.lume.brand.LumeCard
import com.lume.brand.LumeChip
import com.lume.brand.LumeColumns
import com.lume.brand.LumeDisclosure
import com.lume.brand.LumeRow
import com.lume.brand.LumeScreen
import com.lume.brand.LumeSection
import com.lume.brand.LumeSegmented
import com.lume.brand.LumeSwitchRow
import com.lume.brand.LumeTile
import com.lume.connect.sidecar.SidecarTransport
import com.lume.routines.migration.HandoverState
import com.lume.routines.ui.label
import com.lume.routines.ui.ours

@Composable
internal fun HomeScreen(ui: LumeUi, act: LumeActions, wide: Boolean) {
    LumeScreen("Lume", wide, trailing = { LinkChip(ui) }) {
        LumeColumns(
            wide,
            first = {
                LinkCard(ui, act)
                SidecarCard(ui, act)
                if (wide) {
                    ScreenOffSummary(ui, act)
                    AnimationsSummary(ui, act)
                }
            },
            second = {
                Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min), Arrangement.spacedBy(12.dp)) {
                    LumeTile(
                        LumeSection.CLIPBOARD, "Área de transferência",
                        if (!ui.clipSync) "Desligada" else if (ui.conn.connected) "Sincronizada" else "Espera a conexão",
                        Modifier.weight(1f).fillMaxHeight(),
                    ) { act.open(Page.CLIPBOARD) }
                    LumeTile(
                        LumeSection.UNIVERSAL, "Controle universal",
                        if (ui.dragAllowed) "Arrasto permitido" else "Permita o arrasto",
                        Modifier.weight(1f).fillMaxHeight(), act::allowDrag,
                    )
                }
                HeadsetCard(ui, act)
                if (wide) DisplaySummary(ui, act) else ScreenOffSummary(ui, act)
                LumeCard(onClick = { act.open(Page.HEALTH) }) {
                    LumeRow("Saúde do sistema", ui.health.say(), LumeSection.HEALTH) { Chevron(Lume.colors.sub) }
                }
            },
        )
    }
}

@Composable
private fun LinkChip(ui: LumeUi) {
    val c = Lume.colors
    if (ui.conn.connected) LumeChip(transportLabel(ui.conn.transport), c.ok) else LumeChip("Sem conexão", c.warn)
}

@Composable
private fun LinkCard(ui: LumeUi, act: LumeActions) {
    val conn = ui.conn
    val desktop = conn.desktop
    val shape = RoundedCornerShape(26.dp)
    val soft = Color.White.copy(alpha = 0.88f)
    Box(
        Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(
                Brush.linearGradient(
                    0f to Color(0xFF2F8BFF), 0.52f to Color(0xFF0A6FE8), 1f to Color(0xFF0B3C94),
                    start = Offset.Zero, end = Offset.Infinite,
                )
            )
            .clickable(role = Role.Button, onClickLabel = "Reconectar", onClick = act::reconnect)
            .heightIn(min = 122.dp),
    ) {
        // The mark's drawable carries the adaptive icon's margins: drawn larger, into the corner.
        Box(Modifier.align(Alignment.TopEnd).padding(end = 8.dp).size(112.dp)) {
            Image(
                painterResource(com.lume.brand.R.drawable.ic_lume_fg), null,
                Modifier.align(Alignment.Center).requiredSize(216.dp),
            )
        }
        Column(Modifier.fillMaxWidth().padding(20.dp).padding(end = 96.dp)) {
            Text(
                if (desktop != null) "Conectado a" else if (conn.connected) "Conectado" else "Sem conexão",
                fontSize = 13.sp, lineHeight = 18.sp, fontWeight = FontWeight.Medium, color = soft,
            )
            Text(
                desktop?.let { it.name.ifBlank { it.deviceId } } ?: if (conn.connected) "Nenhum computador" else conn.statusLabel,
                fontSize = if (desktop != null) 26.sp else 20.sp, lineHeight = if (desktop != null) 32.sp else 26.sp,
                fontWeight = FontWeight.Bold, letterSpacing = (-0.6).sp, color = Color.White,
            )
            Spacer(Modifier.height(16.dp))
            Text(
                conn.othersLine() ?: if (conn.connected) "Só este aparelho na rede" else "Toque para tentar de novo",
                fontSize = 13.sp, lineHeight = 18.sp, fontWeight = FontWeight.Medium, color = soft,
            )
        }
    }
}

@Composable
private fun SidecarCard(ui: LumeUi, act: LumeActions) = LumeCard {
    val s = ui.sidecar
    var options by rememberSaveable { mutableStateOf(false) }
    LumeRow("Segunda tela", "Use este aparelho como monitor", LumeSection.SIDECAR)
    Spacer(Modifier.height(14.dp))
    LumeSegmented(listOf("extend" to "Estender", "mirror" to "Espelhar"), s.mode, { act.sidecar(s.copy(mode = it)) })
    Spacer(Modifier.height(4.dp))
    LumeDisclosure(
        "Opções: " + (if (s.mode == "extend") PLACES.first { it.first == s.placement }.second.lowercase() + ", " else "") +
            s.transport.label.replaceFirstChar { if (s.transport == SidecarTransport.Choice.WIFI) it else it.lowercaseChar() },
        options, { options = !options },
    ) {
        if (s.mode == "extend") {
            Label("Esta tela fica")
            LumeSegmented(PLACES, s.placement, { act.sidecar(s.copy(placement = it)) })
        }
        Label("Caminho até o computador")
        LumeSegmented(
            SidecarTransport.Choice.entries.map { it.key to it.label }, s.transport.key,
            { key -> SidecarTransport.Choice.of(key)?.let { act.sidecar(s.copy(transport = it)) } },
        )
        Spacer(Modifier.height(2.dp))
    }
    Spacer(Modifier.height(4.dp))
    LumeButton("Usar esta tela", act::startSidecar)
}

private val PLACES = listOf("right" to "Direita", "left" to "Esquerda", "above" to "Acima")

@Composable
private fun Label(text: String) =
    Text(text, Modifier.padding(start = 4.dp), fontSize = 13.sp, lineHeight = 18.sp, color = Lume.colors.sub)

@Composable
private fun HeadsetCard(ui: LumeUi, act: LumeActions) = LumeCard {
    val h = ui.headset
    LumeRow("Fone", h.say(), LumeSection.HEADSET)
    Spacer(Modifier.height(14.dp))
    LumeSegmented(
        listOf("pc" to "Computador", "phone" to "Celular", "tablet" to "Tablet"),
        h.movingTo ?: h.with, act::moveHeadset, enabled = ui.conn.connected && h.movingTo == null,
    )
}

@Composable
private fun ScreenOffSummary(ui: LumeUi, act: LumeActions) {
    val p = ui.routines.prefs
    val waiting = ui.routines.handover == HandoverState.WAITING
    val what = listOfNotNull("modo avião".takeIf { p.airplaneOnScreenOff }, "economia".takeIf { p.powerSaveOnScreenOff })
    LumeCard(onClick = { act.tab(Tab.ROUTINES) }) {
        LumeRow(
            "Ao apagar a tela",
            when {
                waiting -> "Ainda no Lume Routines"
                what.isEmpty() -> "Desligado"
                else -> what.joinToString(" e ").replaceFirstChar(Char::uppercase)
            },
            LumeSection.SCREEN_OFF,
        ) { Chevron(Lume.colors.sub) }
    }
}

@Composable
private fun AnimationsSummary(ui: LumeUi, act: LumeActions) = LumeCard {
    LumeSwitchRow(
        "Animações", ui.routines.prefs.autoAnimationsInApp, act.routines::autoAnimations,
        "Mais rápidas dentro dos apps", LumeSection.ANIMATIONS, enabled = ui.routines.ours,
    )
}

@Composable
private fun DisplaySummary(ui: LumeUi, act: LumeActions) {
    val now = ui.routines.now
    LumeCard(onClick = { act.tab(Tab.ROUTINES) }) {
        LumeRow(
            "Tela", now.display?.label() ?: if (now.loading && now.ready != false) "Lendo…" else "Sem leitura",
            LumeSection.DISPLAY,
        ) { Chevron(Lume.colors.sub) }
    }
}
