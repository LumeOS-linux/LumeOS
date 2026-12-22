package com.lume.routines.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.brand.Lume
import com.lume.brand.LumeCard
import com.lume.brand.LumeColumns
import com.lume.brand.LumeDivider
import com.lume.brand.LumeNotice
import com.lume.brand.LumeRow
import com.lume.brand.LumeScreen
import com.lume.brand.LumeSection
import com.lume.brand.LumeSegmented
import com.lume.brand.LumeStepSlider
import com.lume.brand.LumeSwitchRow
import com.lume.routines.automation.AnimScales
import com.lume.routines.automation.DisplayState
import com.lume.routines.migration.HandoverState
import java.util.Locale

@Composable
fun RoutinesScreen(ui: RoutinesUi, act: RoutinesActions, wide: Boolean) {
    LumeScreen("Rotinas", wide) {
        RoutinesNotices(ui, act)
        LumeColumns(
            wide,
            first = { ScreenOffCard(ui, act); DisplayCard(ui, act); AnimationsCard(ui, act) },
            second = { SystemCard(ui, act) },
        )
    }
}

/** The panel's: what is changed often, without the automations that are set once. */
@Composable
internal fun ColumnScope.PanelCards(ui: RoutinesUi, act: RoutinesActions) {
    RoutinesNotices(ui, act)
    LumeColumns(
        false,
        first = { ScreenOffCard(ui, act); DisplayCard(ui, act); AnimationsCard(ui, act, auto = false) },
        second = { SystemCard(ui, act, wallpaper = false) },
    )
}

@Composable
private fun ColumnScope.RoutinesNotices(ui: RoutinesUi, act: RoutinesActions) {
    val c = Lume.colors
    val gap = @Composable { Spacer(Modifier.height(12.dp)) }
    if (ui.handover == HandoverState.WAITING) {
        LumeNotice(
            "As rotinas ainda estão no Lume Routines",
            "Atualize o Lume Routines para a última versão: ele entrega as rotinas ao Lume e elas passam a rodar aqui.",
            c.warn,
        )
        gap()
    } else if (ui.handover == HandoverState.DONE && ui.oldAppInstalled) {
        LumeNotice("As rotinas já estão no Lume", "O Lume Routines não faz mais nada e pode ser desinstalado.", c.accent)
        gap()
    }
    if (ui.now.ready == false) {
        LumeNotice(
            "O Shizuku não está respondendo",
            "Sem ele o Lume não lê nem muda a tela, a rede e as animações, e as rotinas não rodam.",
            c.danger, "Ver a saúde do sistema", act::openHealth,
        )
        gap()
    }
}

@Composable
private fun ScreenOffCard(ui: RoutinesUi, act: RoutinesActions) = LumeCard {
    LumeRow("Ao apagar a tela", "Volta ao normal quando acender", LumeSection.SCREEN_OFF)
    LumeDivider()
    LumeSwitchRow("Modo avião", ui.prefs.airplaneOnScreenOff, act::airplane, enabled = ui.ours)
    LumeDivider()
    LumeSwitchRow("Economia de bateria", ui.prefs.powerSaveOnScreenOff, act::powerSave, enabled = ui.ours)
}

/** The routines are Lume's: until the old app hands them over, its choices would overwrite these. */
val RoutinesUi.ours: Boolean get() = handover != HandoverState.WAITING

/** A reading, or why there is none. */
private fun Readings.say(what: Busy, value: String?): String = when {
    busy == what -> "Mudando…"
    failed == what -> "Não deu para mudar"
    value != null -> value
    loading && ready != false -> "Lendo…"
    else -> "Sem leitura"
}

private fun Readings.usable(value: Any?) = ready == true && busy == null && value != null

private fun resolutionKey(width: Int) = when (width) {
    in 700..760 -> "720"
    in 1040..1120 -> "1080"
    in 1400..1900 -> "1440"
    else -> null
}

/** "1080p a 120 Hz", with the width itself when it is none of the three. */
fun DisplayState.label(): String {
    val size = when (resolutionKey(width)) {
        "720" -> "720p"
        "1080" -> "1080p"
        "1440" -> "3K"
        else -> "$width px"
    }
    return "$size a $refreshHz Hz"
}

@Composable
private fun DisplayCard(ui: RoutinesUi, act: RoutinesActions) = LumeCard {
    val d = ui.now.display
    val on = ui.now.usable(d)
    LumeRow("Tela", ui.now.say(Busy.DISPLAY, d?.label()), LumeSection.DISPLAY)
    Spacer(Modifier.height(14.dp))
    LumeSegmented(
        listOf("720" to "720p", "1080" to "1080p", "1440" to "3K"),
        d?.let { resolutionKey(it.width) }, { act.resolution(it.toInt()) }, enabled = on,
    )
    Spacer(Modifier.height(10.dp))
    LumeSegmented(
        listOf("60" to "60 Hz", "120" to "120 Hz"),
        d?.refreshHz?.toString(), { act.refreshRate(it.toInt()) }, enabled = on,
    )
}

internal val ANIM_TARGETS = listOf("window" to "Janela", "transition" to "Transição", "animator" to "Efeitos", "all" to "Todas")

/** The scale of [target]; null for "all" when the three differ. */
internal fun AnimScales.of(target: String): Float? = when (target) {
    "window" -> window
    "transition" -> transition
    "animator" -> animator
    else -> animator.takeIf { it == window && it == transition }
}

internal fun times(v: Float): String =
    (if (v == 0f) "0" else String.format(Locale.US, "%.1f", v)).replace('.', ',') + "×"

@Composable
private fun AnimationsCard(ui: RoutinesUi, act: RoutinesActions, auto: Boolean = true) = LumeCard {
    val c = Lume.colors
    val target = ui.prefs.animTarget
    val scales = ui.now.scales
    val read = scales?.of(target)
    // While the finger is on it, the slider is the finger's; then the system's again.
    var held by remember(target, scales) { mutableStateOf<Float?>(null) }
    val shown = held ?: read
    LumeRow("Animações", ui.now.say(Busy.ANIMATIONS, "Menor é mais rápido".takeIf { scales != null }), LumeSection.ANIMATIONS)
    Spacer(Modifier.height(14.dp))
    LumeSegmented(ANIM_TARGETS, target, act::animTarget, enabled = ui.ours)
    Row(Modifier.fillMaxWidth().padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        val word = shown?.let(::times) ?: if (scales != null) "Diferentes" else "–"
        Column(Modifier.weight(1f)) {
            LumeStepSlider(
                shown, { held = it }, { held?.let(act::animScale) },
                "Velocidade das animações", word, enabled = ui.now.usable(scales),
            )
        }
        Text(
            word, Modifier.padding(start = 12.dp), fontSize = 14.sp, lineHeight = 19.sp,
            fontWeight = FontWeight.SemiBold, color = if (shown != null) c.fg else c.sub,
        )
    }
    if (auto) {
        LumeDivider()
        LumeSwitchRow("Mais rápidas dentro dos apps", ui.prefs.autoAnimationsInApp, act::autoAnimations, "Efeitos em 0,3× nos apps e desligados na tela inicial", enabled = ui.ours)
    }
}

@Composable
private fun SystemCard(ui: RoutinesUi, act: RoutinesActions, wallpaper: Boolean = true) = LumeCard {
    val now = ui.now
    LumeRow("Rede", now.say(Busy.NETWORK, now.network5g?.let { if (it) "5G e 4G" else "Só 4G" }), LumeSection.NETWORK)
    Spacer(Modifier.height(14.dp))
    LumeSegmented(
        listOf("5g" to "5G + 4G", "4g" to "Só 4G"),
        now.network5g?.let { if (it) "5g" else "4g" }, { act.network5g(it == "5g") }, enabled = now.usable(now.network5g),
    )
    LumeDivider()
    val adb = now.adb
    LumeSwitchRow(
        "ADB sem fio", adb?.enabled == true, act::adb,
        now.say(Busy.ADB, adb?.let { if (!it.enabled) "Desligado" else it.port?.let { p -> "Porta $p" } ?: "Ligado, sem porta" }),
        LumeSection.ADB, enabled = now.usable(adb),
    )
    if (wallpaper) {
        LumeDivider()
        LumeSwitchRow(
            "Papel de parede", ui.prefs.themeWallpaperEnabled, act::themeWallpaper,
            "Acompanha o tema: ${ui.prefs.lightWallpaperPath.substringAfterLast('/')} e ${ui.prefs.darkWallpaperPath.substringAfterLast('/')}",
            LumeSection.WALLPAPER, enabled = ui.ours,
        )
    }
}
