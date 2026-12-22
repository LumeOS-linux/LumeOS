package com.lume.brand

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** A window at least this wide has the rail and two columns. */
const val LUME_WIDE_DP = 840

/** A scrolling screen under the floating navigation, clear of it, of the bars and of the keyboard. */
@Composable
fun LumeScreen(
    title: String,
    wide: Boolean,
    onBack: (() -> Unit)? = null,
    trailing: @Composable (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(
        Modifier
            .fillMaxSize()
            .imePadding()
            .verticalScroll(rememberScrollState())
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(
                start = if (wide) 146.dp else 16.dp,
                end = if (wide) 34.dp else 16.dp,
                top = 10.dp,
                bottom = if (wide) 30.dp else 108.dp,
            ),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Column(Modifier.widthIn(max = if (wide) 1240.dp else 640.dp).fillMaxWidth()) {
            if (onBack == null) LumeHeader(title, trailing) else PageHeader(title, onBack, trailing)
            content()
        }
    }
}

@Composable
private fun PageHeader(title: String, onBack: () -> Unit, trailing: @Composable (() -> Unit)?) {
    Row(
        Modifier.fillMaxWidth().padding(bottom = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box(
            Modifier
                .size(48.dp)
                .clip(CircleShape)
                .clickable(role = Role.Button, onClick = onBack)
                .semantics { contentDescription = "Voltar" },
            contentAlignment = Alignment.Center,
        ) { Chevron(Lume.colors.fg, 180f, 22) }
        Text(
            title, Modifier.weight(1f).semantics { heading() },
            fontSize = 24.sp, lineHeight = 29.sp, fontWeight = FontWeight.Bold, letterSpacing = (-0.6).sp, color = Lume.colors.fg,
        )
        trailing?.invoke()
    }
}

/** Cards 12 dp apart: one column, or the two side by side on a wide window. */
@Composable
fun LumeColumns(wide: Boolean, first: @Composable ColumnScope.() -> Unit, second: @Composable ColumnScope.() -> Unit) {
    val gap = Arrangement.spacedBy(12.dp)
    if (wide) {
        Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Column(Modifier.weight(1.15f), gap) { first() }
            Column(Modifier.weight(1f), gap) { second() }
        }
    } else {
        Column(Modifier.fillMaxWidth(), gap) { first(); second() }
    }
}

/** Points right; [rotation] turns it. */
@Composable
fun Chevron(color: Color, rotation: Float = 0f, size: Int = 18) {
    Canvas(Modifier.size(size.dp).rotate(rotation)) {
        val w = this.size.width
        val s = 2.dp.toPx()
        drawLine(color, Offset(w * .38f, w * .24f), Offset(w * .64f, w * .5f), s, StrokeCap.Round)
        drawLine(color, Offset(w * .64f, w * .5f), Offset(w * .38f, w * .76f), s, StrokeCap.Round)
    }
}

/** A line of text that shows or hides [content] under it. */
@Composable
fun LumeDisclosure(label: String, open: Boolean, onToggle: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    val c = Lume.colors
    val turn by animateFloatAsState(if (open) 270f else 90f, tween(160), label = "turn")
    Column {
        Row(
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .clickable(role = Role.Button, onClick = onToggle)
                .semantics { stateDescription = if (open) "Aberto" else "Fechado" }
                .heightIn(min = 48.dp)
                .padding(horizontal = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(label, Modifier.weight(1f), fontSize = 13.5.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold, color = c.accent)
            Chevron(c.accent, turn)
        }
        AnimatedVisibility(
            open,
            enter = expandVertically(tween(180)) + fadeIn(tween(180)),
            exit = shrinkVertically(tween(160)) + fadeOut(tween(120)),
        ) { Column(verticalArrangement = Arrangement.spacedBy(10.dp), content = content) }
    }
}

/** Something to know or do, at the top of a screen. */
@Composable
fun LumeNotice(title: String, text: String, color: Color, action: String? = null, onAction: () -> Unit = {}) {
    val c = Lume.colors
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(26.dp)).background(color.copy(alpha = 0.13f)).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(title, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold, color = c.fg)
        Text(text, fontSize = 13.sp, lineHeight = 18.sp, color = c.sub)
        if (action != null) {
            Box(
                Modifier.clip(CircleShape).clickable(role = Role.Button, onClick = onAction).heightIn(min = 48.dp).padding(end = 12.dp),
                contentAlignment = Alignment.CenterStart,
            ) { Text(action, fontSize = 14.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold, color = c.accent) }
        }
    }
}

/** Ten steps, 0.1 to 1.0. [onDone] comes when the finger lifts. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LumeStepSlider(value: Float?, onChange: (Float) -> Unit, onDone: () -> Unit, label: String, spoken: String, enabled: Boolean = true) {
    val c = Lume.colors
    val track = if (enabled) c.brand else c.sub
    Slider(
        value = (value ?: 0.1f).coerceIn(0.1f, 1f),
        onValueChange = onChange,
        onValueChangeFinished = onDone,
        enabled = enabled,
        valueRange = 0.1f..1f,
        steps = 8,
        modifier = Modifier.semantics { contentDescription = label; stateDescription = spoken },
        thumb = { if (value != null) Box(Modifier.size(24.dp).shadow(3.dp, CircleShape).background(Color.White, CircleShape)) },
        track = { state ->
            val at = (state.value - 0.1f) / 0.9f
            Canvas(Modifier.fillMaxWidth().heightIn(min = 6.dp)) {
                val y = size.height / 2
                val w = 6.dp.toPx()
                drawLine(c.fill, Offset(w / 2, y), Offset(size.width - w / 2, y), w, StrokeCap.Round)
                if (value != null && at > 0f) drawLine(track, Offset(w / 2, y), Offset(w / 2 + (size.width - w) * at, y), w, StrokeCap.Round)
            }
        },
    )
}
