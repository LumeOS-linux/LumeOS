package com.lume.brand

import androidx.annotation.DrawableRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** A part of the app: its squircle icon, and its bare glyph (tinted, for navigation). */
enum class LumeSection(@DrawableRes val icon: Int, @DrawableRes val glyph: Int) {
    SIDECAR(R.drawable.ic_section_sidecar, R.drawable.ic_s_sidecar),
    CLIPBOARD(R.drawable.ic_section_clipboard, R.drawable.ic_s_clipboard),
    UNIVERSAL(R.drawable.ic_section_universal, R.drawable.ic_s_universal),
    HEADSET(R.drawable.ic_section_fone, R.drawable.ic_s_fone),
    ROUTINES(R.drawable.ic_section_rotinas, R.drawable.ic_s_rotinas),
    SCREEN_OFF(R.drawable.ic_section_noite, R.drawable.ic_s_noite),
    DISPLAY(R.drawable.ic_section_tela, R.drawable.ic_s_tela),
    ANIMATIONS(R.drawable.ic_section_animacoes, R.drawable.ic_s_animacoes),
    NETWORK(R.drawable.ic_section_rede, R.drawable.ic_s_rede),
    ADB(R.drawable.ic_section_adb, R.drawable.ic_s_adb),
    WALLPAPER(R.drawable.ic_section_wallpaper, R.drawable.ic_s_wallpaper),
    HEALTH(R.drawable.ic_section_saude, R.drawable.ic_s_saude),
    SETTINGS(R.drawable.ic_section_ajustes, R.drawable.ic_s_ajustes),
}

@Composable
fun SectionIcon(section: LumeSection, size: Dp = 42.dp, modifier: Modifier = Modifier) {
    Image(painterResource(section.icon), contentDescription = null, modifier = modifier.size(size))
}

@Composable
fun LumeCard(modifier: Modifier = Modifier, onClick: (() -> Unit)? = null, content: @Composable ColumnScope.() -> Unit) {
    val c = Lume.colors
    val shape = RoundedCornerShape(26.dp)
    Column(
        modifier = modifier
            .fillMaxWidth()
            .then(
                if (c.dark) Modifier
                else Modifier.shadow(5.dp, shape, ambientColor = Color(0x330F172A), spotColor = Color(0x2E0F172A))
            )
            .clip(shape)
            .background(c.card)
            .then(if (onClick != null) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier)
            .padding(16.dp),
        content = content,
    )
}

/** Icon, title and detail, with a control at the end. */
@Composable
fun LumeRow(
    title: String,
    detail: String? = null,
    section: LumeSection? = null,
    modifier: Modifier = Modifier,
    trailing: @Composable (() -> Unit)? = null,
) {
    val c = Lume.colors
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(13.dp)) {
        if (section != null) SectionIcon(section)
        Column(Modifier.weight(1f)) {
            Text(title, fontSize = 15.5.sp, lineHeight = 21.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.18).sp, color = c.fg)
            if (detail != null) Text(detail, fontSize = 13.sp, lineHeight = 18.sp, color = c.sub)
        }
        trailing?.invoke()
    }
}

/** A row that is one switch: all of it is the target. */
@Composable
fun LumeSwitchRow(
    title: String,
    checked: Boolean,
    onChange: (Boolean) -> Unit,
    detail: String? = null,
    section: LumeSection? = null,
    enabled: Boolean = true,
) {
    LumeRow(
        title, detail, section,
        Modifier.toggleable(
            value = checked, enabled = enabled, role = Role.Switch,
            interactionSource = remember { MutableInteractionSource() }, indication = null, onValueChange = onChange,
        ),
    ) { SwitchArt(checked, enabled) }
}

@Composable
fun LumeSwitch(checked: Boolean, onChange: (Boolean) -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier.toggleable(
            value = checked, role = Role.Switch,
            interactionSource = remember { MutableInteractionSource() }, indication = null, onValueChange = onChange,
        )
    ) { SwitchArt(checked) }
}

@Composable
private fun SwitchArt(checked: Boolean, enabled: Boolean = true) {
    val c = Lume.colors
    val track by animateColorAsState(if (checked) c.brand else if (c.dark) Color(0xFF3A4150) else Color(0xFFD5DAE3), tween(160), label = "track")
    val x by animateDpAsState(if (checked) 22.dp else 3.dp, tween(160), label = "knob")
    Box(Modifier.alpha(if (enabled) 1f else 0.4f).size(46.dp, 27.dp).clip(CircleShape).background(track), contentAlignment = Alignment.CenterStart) {
        Box(Modifier.offset(x = x).size(21.dp).shadow(2.dp, CircleShape).background(Color.White, CircleShape))
    }
}

@Composable
fun LumeDivider() {
    Box(Modifier.padding(vertical = 14.dp).fillMaxWidth().height(1.dp).background(Lume.colors.line))
}

/** [options]: key to label. [selected] matching none leaves all of them unselected. */
@Composable
fun LumeSegmented(
    options: List<Pair<String, String>>,
    selected: String?,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val c = Lume.colors
    Row(modifier.fillMaxWidth().clip(CircleShape).background(c.fill).padding(4.dp).selectableGroup()) {
        options.forEach { (key, label) ->
            val on = key == selected
            Box(
                Modifier
                    // even parts, a little wider for a longer word
                    .weight(6f + label.length)
                    .then(if (on) Modifier.shadow(if (c.dark) 0.dp else 2.dp, CircleShape).background(c.thumb, CircleShape) else Modifier)
                    .clip(CircleShape)
                    .selectable(on, enabled = enabled, role = Role.RadioButton) { onSelect(key) }
                    .padding(vertical = 9.dp, horizontal = 2.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    label, fontSize = 13.sp, lineHeight = 17.sp, fontWeight = FontWeight.SemiBold,
                    color = if (on) c.fg else c.sub, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
fun LumeButton(label: String, onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, quiet: Boolean = false) {
    val c = Lume.colors
    Box(
        modifier
            .fillMaxWidth()
            .clip(CircleShape)
            .background(if (enabled && !quiet) c.brand else c.fill)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(vertical = 13.dp, horizontal = 16.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label, fontSize = 14.5.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center,
            color = if (!enabled) c.sub else if (quiet) c.accent else Color.White,
        )
    }
}

/** A dot and a word: the connection, a state. */
@Composable
fun LumeChip(label: String, color: Color, modifier: Modifier = Modifier, onClick: (() -> Unit)? = null) {
    Row(
        modifier
            .clip(CircleShape)
            .background(color.copy(alpha = 0.13f))
            .then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier)
            .padding(horizontal = 12.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box(Modifier.size(7.dp).background(color, CircleShape))
        Text(label, fontSize = 12.5.sp, lineHeight = 16.sp, fontWeight = FontWeight.SemiBold, color = color, maxLines = 1)
    }
}

/** A half-width card: icon over title and state. */
@Composable
fun LumeTile(section: LumeSection, title: String, detail: String, modifier: Modifier = Modifier, onClick: (() -> Unit)? = null) {
    val c = Lume.colors
    LumeCard(modifier, onClick) {
        SectionIcon(section, 38.dp)
        Spacer(Modifier.height(14.dp))
        Text(title, fontSize = 14.5.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.14).sp, color = c.fg)
        Text(detail, fontSize = 13.sp, lineHeight = 18.sp, color = c.sub)
    }
}

/** A screen's title, with a chip at the end. */
@Composable
fun LumeHeader(title: String, trailing: @Composable (() -> Unit)? = null) {
    Row(
        Modifier.fillMaxWidth().padding(start = 6.dp, end = 6.dp, top = 8.dp, bottom = 18.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title, Modifier.weight(1f).semantics { heading() }, fontSize = 32.sp, lineHeight = 36.sp, fontWeight = FontWeight.Bold,
            letterSpacing = (-1.1).sp, color = Lume.colors.fg,
        )
        trailing?.invoke()
    }
}
