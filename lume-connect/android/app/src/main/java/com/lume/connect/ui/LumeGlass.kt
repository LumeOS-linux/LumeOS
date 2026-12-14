package com.lume.connect.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

@Immutable
data class LumePalette(
    val isDark: Boolean,
    val bg: Color,
    val cardTop: Color,
    val cardBottom: Color,
    val glass: Color,
    val glassStrong: Color,
    val glassSubtle: Color,
    val border: Color,
    val specularTop: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val blueTop: Color,
    val blueBottom: Color,
    val blueSoft: Color,
    val blueText: Color,
    val blueAccent: Color,
    val green: Color,
    val greenSoft: Color,
    val amber: Color,
    val red: Color,
    val shadowAmbient: Color,
    val shadowSpot: Color
)

@Composable
fun rememberLumePalette(dark: Boolean = isSystemInDarkTheme()): LumePalette {
    return remember(dark) {
        if (dark) {
            // One UI 9.5 — OLED Puro (#000000) + Azul Sóbrio + Mais Sólido
            LumePalette(
                isDark = true,
                bg = Color(0xFF000000),
                cardTop = Color(0xE6191D26),
                cardBottom = Color(0xF012151D),
                glass = Color(0xEB161A23),
                glassStrong = Color(0xF21A1F2A),
                glassSubtle = Color(0x11FFFFFF),
                border = Color(0x0EFFFFFF),
                specularTop = Color(0x18FFFFFF),
                textPrimary = Color(0xFFF3F6FC),
                textSecondary = Color(0x9EE2EAF8),
                blueTop = Color(0xFF5882C8),
                blueBottom = Color(0xFF3D63A6),
                blueSoft = Color(0x385882C8),
                blueText = Color(0xFFF8FAFF),
                blueAccent = Color(0xFF9DC0F8),
                green = Color(0xFF4ED496),
                greenSoft = Color(0x294ED496),
                amber = Color(0xFFE2B25C),
                red = Color(0xFFE06470),
                shadowAmbient = Color(0xCC000000),
                shadowSpot = Color(0xE6000000)
            )
        } else {
            LumePalette(
                isDark = false,
                bg = Color(0xFFF5F7FB),
                cardTop = Color(0xEBFFFFFF),
                cardBottom = Color(0xE0F6F9FF),
                glass = Color(0xE6FFFFFF),
                glassStrong = Color(0xF5FFFFFF),
                glassSubtle = Color(0x0E0F172A),
                border = Color(0x140F172A),
                specularTop = Color(0xFFFFFFFF),
                textPrimary = Color(0xFF111520),
                textSecondary = Color(0x99111520),
                blueTop = Color(0xFF4B75BC),
                blueBottom = Color(0xFF345896),
                blueSoft = Color(0x243D63A6),
                blueText = Color(0xFFFFFFFF),
                blueAccent = Color(0xFF32589A),
                green = Color(0xFF1D9F64),
                greenSoft = Color(0x221D9F64),
                amber = Color(0xFFB7791F),
                red = Color(0xFFC84552),
                shadowAmbient = Color(0x200F172A),
                shadowSpot = Color(0x2B0F172A)
            )
        }
    }
}

@Composable
fun GlassCard(
    p: LumePalette,
    modifier: Modifier = Modifier,
    cornerRadius: Dp = 30.dp,
    padding: Dp = 16.dp,
    content: @Composable ColumnScope.() -> Unit
) {
    val shape = RoundedCornerShape(cornerRadius)
    val rimBrush = Brush.verticalGradient(listOf(p.specularTop, p.border, Color.Transparent))
    Column(
        modifier = modifier
            .fillMaxWidth()
            .shadow(
                elevation = if (p.isDark) 18.dp else 12.dp,
                shape = shape,
                ambientColor = p.shadowAmbient,
                spotColor = p.shadowSpot
            )
            .clip(shape)
            .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
            .border(0.65.dp, rimBrush, shape)
            .padding(padding),
        content = content
    )
}

@Composable
fun SoberSegmentedControl(
    p: LumePalette,
    options: List<Pair<String, String>>,
    selectedKey: String,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier
) {
    // One UI 9.5 full-pill segmented control
    val containerShape = CircleShape
    Row(
        modifier = modifier
            .fillMaxWidth()
            .clip(containerShape)
            .background(p.glassSubtle)
            .border(0.65.dp, p.border, containerShape)
            .padding(4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        options.forEach { (key, label) ->
            val active = key == selectedKey
            val txtColor by animateColorAsState(
                if (active) p.blueText else p.textSecondary,
                tween(180),
                label = "segTxt"
            )
            Box(
                modifier = Modifier
                    .weight(1f)
                    .then(
                        if (active) {
                            Modifier
                                .shadow(10.dp, CircleShape, ambientColor = p.blueBottom, spotColor = p.blueBottom)
                                .clip(CircleShape)
                                .background(Brush.verticalGradient(listOf(p.blueTop, p.blueBottom)))
                                .border(0.6.dp, Color.White.copy(alpha = 0.18f), CircleShape)
                        } else {
                            Modifier.clip(CircleShape)
                        }
                    )
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null
                    ) { onSelect(key) }
                    .padding(vertical = 10.dp),
                contentAlignment = Alignment.Center
            ) {
                Text(label, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = txtColor)
            }
        }
    }
}

@Composable
fun SoberPrimaryButton(
    p: LumePalette,
    label: String,
    enabled: Boolean = true,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    Box(
        modifier = modifier
            .fillMaxWidth()
            .shadow(
                elevation = if (enabled) 14.dp else 0.dp,
                shape = CircleShape,
                ambientColor = p.blueBottom,
                spotColor = p.blueBottom
            )
            .clip(CircleShape)
            .background(
                if (enabled) Brush.verticalGradient(listOf(p.blueTop, p.blueBottom))
                else Brush.verticalGradient(listOf(p.glassSubtle, p.glassSubtle))
            )
            .border(0.6.dp, if (enabled) Color.White.copy(alpha = 0.18f) else p.border, CircleShape)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(vertical = 13.dp, horizontal = 16.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            label,
            fontSize = 13.5.sp,
            fontWeight = FontWeight.SemiBold,
            color = if (enabled) p.blueText else p.textSecondary
        )
    }
}

@Composable
fun SoberStatusPill(
    text: String,
    fg: Color,
    bg: Color,
    modifier: Modifier = Modifier
) {
    Box(
        modifier = modifier
            .clip(CircleShape)
            .background(bg)
            .padding(horizontal = 10.dp, vertical = 4.dp)
    ) {
        Text(text, fontSize = 11.sp, fontWeight = FontWeight.SemiBold, color = fg)
    }
}

@Composable
fun IconOrb(
    p: LumePalette,
    lit: Boolean = false,
    size: Dp = 38.dp,
    content: @Composable () -> Unit
) {
    // One UI 9.5 circular concentric orb
    Box(
        modifier = Modifier
            .size(size)
            .then(
                if (lit) {
                    Modifier
                        .shadow(14.dp, CircleShape, ambientColor = p.blueTop, spotColor = p.blueTop)
                        .clip(CircleShape)
                        .background(Brush.verticalGradient(listOf(p.blueTop, p.blueBottom)))
                        .border(0.6.dp, Color.White.copy(alpha = 0.20f), CircleShape)
                } else {
                    Modifier
                        .clip(CircleShape)
                        .background(p.glassSubtle)
                        .border(0.6.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                }
            ),
        contentAlignment = Alignment.Center
    ) {
        content()
    }
}

@Composable
fun SoberSwitch(
    p: LumePalette,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit
) {
    val trackColor by animateColorAsState(
        if (checked) p.green else Color(0x5278808E),
        tween(200),
        label = "swTrack"
    )
    Box(
        modifier = Modifier
            .size(width = 46.dp, height = 27.dp)
            .clip(CircleShape)
            .background(trackColor)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null
            ) { onCheckedChange(!checked) }
            .padding(3.dp),
        contentAlignment = if (checked) Alignment.CenterEnd else Alignment.CenterStart
    ) {
        Box(
            modifier = Modifier
                .size(21.dp)
                .shadow(4.dp, CircleShape)
                .clip(CircleShape)
                .background(Color.White)
        )
    }
}
