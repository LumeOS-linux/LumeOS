package com.lume.routines.ui

import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.routines.LumeWidgetsApp
import com.lume.routines.automation.AnimScales
import com.lume.routines.widget.WidgetUpdater
import java.util.Locale

/**
 * Floating iOS Liquid Glass dropdown popover opened when tapping the animation type
 * selector pill on the Animations home-screen widget.
 */
class AnimTypePickerActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            window.attributes = window.attributes.apply {
                blurBehindRadius = 46
            }
        }

        val app = application as LumeWidgetsApp
        setContent {
            val selected = remember { app.store.selectedAnimWidgetType }
            var scales by remember { mutableStateOf(AnimScales(0.5f, 0.5f, 0.3f)) }

            LaunchedEffect(Unit) {
                runCatching { app.controller.readAnimScales() }.getOrNull()?.let { scales = it }
            }

            fun fmt(v: Float) = String.format(Locale.US, "%.1f×", v)

            val options = listOf(
                Triple("window", "Janela", fmt(scales.window)),
                Triple("transition", "Transição", fmt(scales.transition)),
                Triple("animator", "Animator", fmt(scales.animator)),
                Triple("all", "Todos (3)", "sync")
            )

            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color(0x6606070B))
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null
                    ) { finish() },
                contentAlignment = Alignment.Center
            ) {
                val shape = RoundedCornerShape(24.dp)
                Column(
                    modifier = Modifier
                        .padding(horizontal = 28.dp)
                        .widthIn(min = 248.dp, max = 320.dp)
                        .shadow(28.dp, shape, ambientColor = Color(0xCC000000), spotColor = Color(0xDD000000))
                        .clip(shape)
                        .background(Color(0xF013161E))
                        .border(
                            0.7.dp,
                            Brush.verticalGradient(listOf(Color(0x22FFFFFF), Color(0x0DFFFFFF))),
                            shape
                        )
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null
                        ) {}
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 6.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        Box(
                            modifier = Modifier
                                .size(24.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(Brush.verticalGradient(listOf(Color(0xFF527BC0), Color(0xFF3C61A3)))),
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(
                                Icons.Rounded.Bolt,
                                contentDescription = null,
                                tint = Color(0xFFF6F8FD),
                                modifier = Modifier.size(14.dp)
                            )
                        }
                        Text(
                            "TIPO DE ANIMAÇÃO",
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Bold,
                            letterSpacing = 0.8.sp,
                            color = Color(0x99E2E8F0)
                        )
                    }

                    options.forEach { (key, label, valueText) ->
                        val isActive = key == selected
                        val rowShape = RoundedCornerShape(14.dp)
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(rowShape)
                                .background(if (isActive) Color(0x3D527BC0) else Color.Transparent)
                                .border(
                                    width = if (isActive) 0.7.dp else 0.dp,
                                    color = if (isActive) Color(0x3B9CC0FA) else Color.Transparent,
                                    shape = rowShape
                                )
                                .clickable {
                                    app.store.selectedAnimWidgetType = key
                                    WidgetUpdater.refreshAll(this@AnimTypePickerActivity)
                                    finish()
                                }
                                .padding(horizontal = 12.dp, vertical = 11.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp)
                            ) {
                                Text(
                                    label,
                                    fontSize = 14.sp,
                                    fontWeight = if (isActive) FontWeight.SemiBold else FontWeight.Medium,
                                    color = if (isActive) Color(0xFFF6F8FD) else Color(0xD9F2F4F7)
                                )
                                if (isActive) {
                                    Icon(
                                        Icons.Rounded.Check,
                                        contentDescription = null,
                                        tint = Color(0xFF9AC0FA),
                                        modifier = Modifier.size(15.dp)
                                    )
                                }
                            }
                            Text(
                                valueText,
                                fontSize = 12.sp,
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.SemiBold,
                                color = if (isActive) Color(0xFFA9C6FA) else Color(0x8CE2E8F0)
                            )
                        }
                    }
                }
            }
        }
    }
}
