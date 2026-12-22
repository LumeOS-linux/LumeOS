package com.lume.routines.ui

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.brand.Lume
import com.lume.brand.LumeRow
import com.lume.brand.LumeSection
import com.lume.brand.LumeTheme
import com.lume.routines.automation.AnimScales
import com.lume.routines.routines
import com.lume.routines.widget.WidgetUpdater

/** Which animation scale the widget changes. Opened from the widget. */
class AnimTypePickerActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val clear = android.graphics.Color.TRANSPARENT
        enableEdgeToEdge(SystemBarStyle.dark(clear), SystemBarStyle.dark(clear))
        window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
        window.attributes = window.attributes.apply { blurBehindRadius = 46 }

        val runtime = routines
        setContent {
            var scales by remember { mutableStateOf<AnimScales?>(null) }
            LaunchedEffect(Unit) { scales = runtime.controller.readAnimScales() }
            LumeTheme {
                AnimTypeSheet(runtime.store.selectedAnimWidgetType, scales, ::finish) {
                    runtime.store.selectedAnimWidgetType = it
                    WidgetUpdater.refreshAll(this)
                    finish()
                }
            }
        }
    }
}

@Composable
fun AnimTypeSheet(selected: String, scales: AnimScales?, close: () -> Unit, onPick: (String) -> Unit) {
    val c = Lume.colors
    Box(
        Modifier
            .fillMaxSize()
            .clickable(remember { MutableInteractionSource() }, null, onClickLabel = "Fechar", onClick = close)
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(24.dp),
        contentAlignment = Alignment.Center,
    ) {
        Column(
            Modifier
                .widthIn(max = 340.dp)
                .fillMaxWidth()
                .clip(RoundedCornerShape(30.dp))
                .background(c.card.copy(alpha = 0.92f))
                .verticalScroll(rememberScrollState())
                .padding(12.dp)
                .selectableGroup(),
        ) {
            Box(Modifier.padding(6.dp).semantics { heading() }) {
                LumeRow("Animações", "O que o widget muda", LumeSection.ANIMATIONS)
            }
            ANIM_TARGETS.forEach { (key, label) ->
                val on = key == selected
                Row(
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(18.dp))
                        .background(if (on) c.fill else Color.Transparent)
                        .selectable(on, role = Role.RadioButton) { onPick(key) }
                        .heightIn(min = 50.dp)
                        .padding(horizontal = 14.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        label, Modifier.weight(1f), fontSize = 15.sp, lineHeight = 20.sp,
                        fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium, color = if (on) c.accent else c.fg,
                    )
                    scales?.let { s ->
                        Text(s.of(key)?.let(::times) ?: "Diferentes", fontSize = 13.5.sp, lineHeight = 18.sp, fontWeight = FontWeight.Medium, color = c.sub)
                    }
                }
            }
        }
    }
}
