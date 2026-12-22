package com.lume.brand

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

data class LumeTab(val label: String, @DrawableRes val glyph: Int, val isMark: Boolean = false)

/**
 * A screen under a floating navigation: a bar at the bottom, a rail on a wide window. The
 * navigation is glass over what is really behind it: [content] is recorded and drawn blurred
 * under the bar, clipped to it.
 */
@Composable
fun LumeScaffold(
    tabs: List<LumeTab>,
    selected: Int,
    onSelect: (Int) -> Unit,
    wide: Boolean,
    modifier: Modifier = Modifier,
    navModifier: @Composable BoxScope.() -> Modifier,
    content: @Composable () -> Unit,
) {
    val c = Lume.colors
    val screen = rememberGraphicsLayer()
    Box(modifier.background(c.bg)) {
        Box(
            Modifier.drawWithContent {
                screen.record { drawRect(c.bg); this@drawWithContent.drawContent() }
                drawLayer(screen)
            }
        ) { content() }
        Nav(tabs, selected, onSelect, wide, screen, navModifier())
    }
}

@Composable
private fun Nav(
    tabs: List<LumeTab>, selected: Int, onSelect: (Int) -> Unit, wide: Boolean, screen: GraphicsLayer, modifier: Modifier,
) {
    val c = Lume.colors
    val shape = RoundedCornerShape(if (wide) 36.dp else 31.dp)
    val blurred = rememberGraphicsLayer()
    val density = LocalDensity.current
    val blur = remember(density) { with(density) { BlurEffect(18.dp.toPx(), 18.dp.toPx(), TileMode.Clamp) } }
    var at by remember { mutableStateOf(Offset.Zero) }
    // The first frame leaves the blur out, so that the page comes up right behind the splash.
    var settled by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { repeat(2) { withFrameNanos { } }; settled = true }
    val glass = modifier
        .shadow(14.dp, shape, ambientColor = Color(0x660B1A3A), spotColor = Color(0x660B1A3A))
        .onGloballyPositioned { at = it.positionInRoot() }
        .clip(shape)
        .drawWithContent {
            if (settled) {
                blurred.renderEffect = blur
                blurred.record { translate(-at.x, -at.y) { drawLayer(screen) } }
                drawLayer(blurred)
            } else {
                drawRect(c.bg)
            }
            drawRect(c.bar)
            drawContent()
        }
        .border(1.dp, c.rim, shape)
        .padding(5.dp)
        .selectableGroup()
    val items = @Composable {
        tabs.forEachIndexed { i, t ->
            val on = i == selected
            val ink = if (on) c.accent else c.sub
            Column(
                Modifier
                    .size(if (wide) 80.dp else 92.dp, if (wide) 66.dp else 52.dp)
                    .clip(RoundedCornerShape(if (wide) 30.dp else 26.dp))
                    .background(if (on) c.fill else Color.Transparent)
                    .selectable(on, remember { MutableInteractionSource() }, null, role = Role.Tab) { onSelect(i) },
                verticalArrangement = Arrangement.spacedBy(2.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(Modifier.size(23.dp), contentAlignment = Alignment.Center) {
                    // the mark's drawable carries the adaptive icon's margins
                    Icon(painterResource(t.glyph), null, if (t.isMark) Modifier.requiredSize(52.dp) else Modifier.size(23.dp), tint = ink)
                }
                Text(t.label, fontSize = 11.sp, lineHeight = 14.sp, fontWeight = FontWeight.SemiBold, color = ink)
            }
        }
    }
    if (wide) Column(glass) { items() } else Row(glass) { items() }
}
