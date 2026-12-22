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
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.routines.LumeWidgetsApp

/**
 * Floating iOS Liquid Glass Quick Control Sheet with real-time Android 12+ backdrop blur.
 * Triggered from the "Lume Painel" Quick Settings Tile or Lume Routines header.
 */
class BlurPanelActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
            window.attributes = window.attributes.apply {
                blurBehindRadius = 76
            }
            window.setBackgroundBlurRadius(60)
        }

        val app = application as LumeWidgetsApp
        setContent {
            val dark = isSystemInDarkTheme()
            val p = rememberRoutinesPalette(dark)
            MaterialTheme(
                colorScheme = if (dark) {
                    darkColorScheme(primary = p.blueTop, background = p.bg, surface = p.glassStrong)
                } else {
                    lightColorScheme(primary = p.blueTop, background = p.bg, surface = p.glassStrong)
                }
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null
                        ) { finish() }
                        .navigationBarsPadding()
                        .padding(horizontal = 12.dp, vertical = 16.dp),
                    contentAlignment = Alignment.BottomCenter
                ) {
                    val sheetShape = RoundedCornerShape(34.dp)
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .shadow(28.dp, sheetShape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
                            .clip(sheetShape)
                            .background(p.glassStrong)
                            .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border, Color.Transparent)), sheetShape)
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null
                            ) {}
                            .padding(16.dp)
                    ) {
                        // Grabber handle
                        Box(
                            modifier = Modifier
                                .size(width = 40.dp, height = 4.5.dp)
                                .clip(CircleShape)
                                .background(p.textSecondary.copy(alpha = 0.45f))
                                .align(Alignment.CenterHorizontally)
                        )
                        Spacer(Modifier.height(12.dp))
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Column {
                                Text("Lume Painel", fontSize = 19.sp, fontWeight = FontWeight.Bold, color = p.textPrimary)
                                Text("Quick Settings • Blur nativo", fontSize = 11.5.sp, color = p.textSecondary)
                            }
                            Box(
                                modifier = Modifier
                                    .clip(CircleShape)
                                    .background(p.glassSubtle)
                                    .clickable { finish() }
                                    .padding(horizontal = 12.dp, vertical = 6.dp)
                            ) {
                                Text("Fechar", fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                            }
                        }
                        Spacer(Modifier.height(10.dp))
                        RoutinesDashboard(app = app, p = p, compactOverlay = true)
                    }
                }
            }
        }
    }
}
