package com.lume.routines.ui

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AirplanemodeActive
import androidx.compose.material.icons.outlined.BatterySaver
import androidx.compose.material.icons.outlined.BlurOn
import androidx.compose.material.icons.outlined.CellTower
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material.icons.outlined.Wallpaper
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.KeyboardArrowDown
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.routines.LumeWidgetsApp
import com.lume.routines.automation.AdbWifiState
import com.lume.routines.automation.DisplayState
import com.lume.routines.automation.LumeRoutinesService
import com.lume.routines.widget.WidgetUpdater
import kotlinx.coroutines.launch
import java.util.Locale
import kotlin.math.roundToInt

@Immutable
internal data class RoutinesPalette(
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
    val blueText: Color,
    val blueAccent: Color,
    val green: Color,
    val amber: Color,
    val shadowAmbient: Color,
    val shadowSpot: Color
)

@Composable
internal fun rememberRoutinesPalette(dark: Boolean = isSystemInDarkTheme()): RoutinesPalette {
    return remember(dark) {
        if (dark) {
            // One UI 9.5 — OLED Puro (#000000) + Azul Sóbrio + Mais Sólido
            RoutinesPalette(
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
                blueText = Color(0xFFF8FAFF),
                blueAccent = Color(0xFF9DC0F8),
                green = Color(0xFF4ED496),
                amber = Color(0xFFE2B25C),
                shadowAmbient = Color(0xCC000000),
                shadowSpot = Color(0xE6000000)
            )
        } else {
            RoutinesPalette(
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
                blueText = Color(0xFFFFFFFF),
                blueAccent = Color(0xFF32589A),
                green = Color(0xFF1D9F64),
                amber = Color(0xFFB7791F),
                shadowAmbient = Color(0x200F172A),
                shadowSpot = Color(0x2B0F172A)
            )
        }
    }
}

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        LumeRoutinesService.ensureRunning(this)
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
                RoutinesFullScreen(app, p)
            }
        }
    }
}

@Composable
private fun RoutinesFullScreen(app: LumeWidgetsApp, p: RoutinesPalette) {
    val ctx = LocalContext.current
    var bridgeReady by remember { mutableStateOf(false) }
    var refreshTrigger by remember { mutableStateOf(0) }

    Box(modifier = Modifier.fillMaxSize().background(p.bg)) {
        // Pure OLED #000000 background (zero ambient mesh glow)
        RoutinesDashboard(
            app = app,
            p = p,
            compactOverlay = false,
            refreshKey = refreshTrigger,
            onBridgeState = { bridgeReady = it },
            headerSlot = {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(top = 26.dp, bottom = 8.dp, start = 4.dp, end = 4.dp),
                    verticalAlignment = Alignment.Bottom,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            "Routines",
                            fontSize = 31.sp,
                            fontWeight = FontWeight.Normal,
                            letterSpacing = (-0.8).sp,
                            color = p.textPrimary
                        )
                        Spacer(Modifier.height(3.dp))
                        Text(
                            "Device Controls via Bridge",
                            fontSize = 13.sp,
                            color = p.textSecondary
                        )
                    }
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Box(
                            modifier = Modifier
                                .size(34.dp)
                                .shadow(10.dp, CircleShape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
                                .clip(CircleShape)
                                .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
                                .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                                .clickable { ctx.startActivity(Intent(ctx, BlurPanelActivity::class.java)) },
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(Icons.Outlined.BlurOn, contentDescription = "Painel Blur", tint = p.textPrimary, modifier = Modifier.size(17.dp))
                        }
                        Row(
                            modifier = Modifier
                                .shadow(10.dp, CircleShape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
                                .clip(CircleShape)
                                .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
                                .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                                .clickable { refreshTrigger++ }
                                .padding(horizontal = 12.dp, vertical = 7.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(7.dp)
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(if (bridgeReady) p.green else p.amber)
                            )
                            Text(
                                if (bridgeReady) "Bridge OK" else "Aguardando",
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = p.textPrimary
                            )
                        }
                    }
                }
            }
        )

        // Subtle Top Status-Bar Fade Mask
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(46.dp)
                .align(Alignment.TopCenter)
                .background(
                    Brush.verticalGradient(
                        0f to p.bg.copy(alpha = 0.96f),
                        1f to Color.Transparent
                    )
                )
        )

        // Bottom Edge Fade Mask
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(58.dp)
                .align(Alignment.BottomCenter)
                .background(
                    Brush.verticalGradient(
                        0f to Color.Transparent,
                        1f to p.bg.copy(alpha = 0.96f)
                    )
                )
        )
    }
}

@Composable
internal fun RoutinesDashboard(
    app: LumeWidgetsApp,
    p: RoutinesPalette,
    compactOverlay: Boolean,
    refreshKey: Int = 0,
    onBridgeState: (Boolean) -> Unit = {},
    headerSlot: (@Composable () -> Unit)? = null
) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()

    var prefs by remember { mutableStateOf(app.store.load()) }
    var adbState by remember { mutableStateOf(AdbWifiState(false, null)) }
    var is5G by remember { mutableStateOf(false) }
    var display by remember { mutableStateOf(DisplayState(1080, 120)) }
    var winAnim by remember { mutableFloatStateOf(0.5f) }
    var transAnim by remember { mutableFloatStateOf(0.5f) }
    var durAnim by remember { mutableFloatStateOf(0.3f) }
    var animType by remember { mutableStateOf(app.store.selectedAnimWidgetType) }

    LaunchedEffect(refreshKey) {
        val ready = app.controller.isBridgeReady()
        onBridgeState(ready)
        prefs = app.store.load()
        animType = app.store.selectedAnimWidgetType
        if (ready) {
            adbState = app.controller.readAdbWifi()
            is5G = app.controller.is5GAllowed()
            display = app.controller.readDisplay()
            val sc = app.controller.readAnimScales()
            winAnim = sc.window
            transAnim = sc.transition
            durAnim = sc.animator
        }
        WidgetUpdater.refreshAll(ctx)
    }

    LazyColumn(
        contentPadding = if (compactOverlay) {
            PaddingValues(vertical = 4.dp)
        } else {
            PaddingValues(top = 46.dp, bottom = 52.dp, start = 16.dp, end = 16.dp)
        },
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        if (headerSlot != null) {
            item { headerSlot() }
        }
        // 1. Compact Full-Capsule Tiles: Rede + ADB Wi-Fi (ONLY circular orb lights up in Azul Sóbrio)
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(11.dp), modifier = Modifier.fillMaxWidth()) {
                CompactOrbTile(
                    p = p,
                    icon = Icons.Outlined.CellTower,
                    title = "Rede",
                    subtitle = if (is5G) "5G + 4G" else "Só 4G",
                    active = is5G,
                    monoSubtitle = false,
                    modifier = Modifier.weight(1f)
                ) {
                    scope.launch {
                        is5G = app.controller.toggle5G()
                        WidgetUpdater.refreshAll(ctx)
                    }
                }
                CompactOrbTile(
                    p = p,
                    icon = Icons.Outlined.Terminal,
                    title = "ADB Wi-Fi",
                    subtitle = if (adbState.enabled) ":${adbState.port ?: "ON"}" else "Desligado",
                    active = adbState.enabled,
                    monoSubtitle = adbState.enabled,
                    modifier = Modifier.weight(1f)
                ) {
                    scope.launch {
                        adbState = app.controller.toggleAdbWifi()
                        WidgetUpdater.refreshAll(ctx)
                    }
                }
            }
        }

        // 2. Animações — Dropdown (Janela / Transição / Animator / Todos) + 10-step 0.1..1.0 Slider
        item {
            AnimationsDeckCard(
                p = p,
                selectedType = animType,
                winAnim = winAnim,
                transAnim = transAnim,
                durAnim = durAnim,
                showAutoSwitch = !compactOverlay,
                autoEnabled = prefs.autoAnimationsInApp,
                onSelectType = { t ->
                    animType = t
                    app.store.selectedAnimWidgetType = t
                    WidgetUpdater.refreshAll(ctx)
                },
                onSetStep = { step ->
                    val v = (step.coerceIn(1, 10)) / 10f
                    when (animType) {
                        "window" -> winAnim = v
                        "transition" -> transAnim = v
                        "animator" -> durAnim = v
                        else -> {
                            winAnim = v
                            transAnim = v
                            durAnim = v
                        }
                    }
                    scope.launch {
                        val updated = app.controller.setAnimTargetScale(animType, v)
                        winAnim = updated.window
                        transAnim = updated.transition
                        durAnim = updated.animator
                        WidgetUpdater.refreshAll(ctx)
                    }
                },
                onToggleAuto = { enabled ->
                    app.store.setAutoAnimationsInApp(enabled)
                    prefs = app.store.load()
                }
            )
        }

        // 3. Ao apagar a tela — Dual Pill Sub-Cards inside one Card
        item {
            RoutinesGlassCard(p, cornerRadius = 30.dp, padding = 15.dp) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Ao apagar a tela", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                    Text("Automático", fontSize = 11.5.sp, fontWeight = FontWeight.Medium, color = p.textSecondary)
                }
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(9.dp), modifier = Modifier.fillMaxWidth()) {
                    ScreenOffSubCard(
                        p = p,
                        icon = Icons.Outlined.AirplanemodeActive,
                        title = "Avião",
                        active = prefs.airplaneOnScreenOff,
                        modifier = Modifier.weight(1f)
                    ) {
                        app.store.setAirplaneOnScreenOff(!prefs.airplaneOnScreenOff)
                        prefs = app.store.load()
                        WidgetUpdater.refreshAll(ctx)
                    }
                    ScreenOffSubCard(
                        p = p,
                        icon = Icons.Outlined.BatterySaver,
                        title = "Economia",
                        active = prefs.powerSaveOnScreenOff,
                        modifier = Modifier.weight(1f)
                    ) {
                        app.store.setPowerSaveOnScreenOff(!prefs.powerSaveOnScreenOff)
                        prefs = app.store.load()
                        WidgetUpdater.refreshAll(ctx)
                    }
                }
            }
        }

        // 4. Tela — Resolução + Taxa de Atualização
        item {
            val resKey = when {
                display.width <= 760 -> "720"
                display.width <= 1120 -> "1080"
                else -> "1440"
            }
            val resLabel = when (resKey) {
                "720" -> "720p"
                "1080" -> "1080p"
                else -> "3K"
            }
            RoutinesGlassCard(p, cornerRadius = 30.dp, padding = 15.dp) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text("Tela", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                    Text("$resLabel • ${display.refreshHz} Hz", fontSize = 12.sp, fontWeight = FontWeight.Medium, color = p.textSecondary)
                }
                Spacer(Modifier.height(10.dp))
                RoutinesSegmented(
                    p = p,
                    options = listOf("720" to "720p", "1080" to "1080p", "1440" to "3K"),
                    selectedKey = resKey
                ) { w ->
                    scope.launch {
                        display = app.controller.setResolution(w.toInt())
                        WidgetUpdater.refreshAll(ctx)
                    }
                }
                Spacer(Modifier.height(8.dp))
                RoutinesSegmented(
                    p = p,
                    options = listOf("60" to "60 Hz", "120" to "120 Hz"),
                    selectedKey = if (display.refreshHz <= 60) "60" else "120"
                ) { hz ->
                    scope.launch {
                        display = app.controller.setRefreshRate(hz.toInt())
                        WidgetUpdater.refreshAll(ctx)
                    }
                }
            }
        }

        // 5. Wallpaper pelo tema (full-capsule card)
        if (!compactOverlay) {
            item {
                val capShape = CircleShape
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .shadow(if (p.isDark) 18.dp else 12.dp, capShape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
                        .clip(capShape)
                        .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
                        .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border, Color.Transparent)), capShape)
                        .padding(start = 10.dp, end = 14.dp, top = 10.dp, bottom = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(38.dp)
                            .then(
                                if (prefs.themeWallpaperEnabled) {
                                    Modifier
                                        .shadow(12.dp, CircleShape, ambientColor = p.blueTop, spotColor = p.blueTop)
                                        .clip(CircleShape)
                                        .background(Brush.verticalGradient(listOf(p.blueTop, p.blueBottom)))
                                        .border(0.6.dp, Color.White.copy(alpha = 0.18f), CircleShape)
                                } else {
                                    Modifier
                                        .clip(CircleShape)
                                        .background(p.glassSubtle)
                                        .border(0.6.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                                }
                            ),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(
                            Icons.Outlined.Wallpaper,
                            contentDescription = null,
                            tint = if (prefs.themeWallpaperEnabled) p.blueText else p.textPrimary,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Wallpaper pelo tema", fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                        Text("claro.jpg ↔ escuro.jpg", fontSize = 11.5.sp, color = p.textSecondary)
                    }
                    RoutinesSwitch(p, prefs.themeWallpaperEnabled) {
                        app.store.setThemeWallpaperEnabled(it)
                        prefs = app.store.load()
                    }
                }
            }
        }
    }
}

@Composable
private fun CompactOrbTile(
    p: RoutinesPalette,
    icon: ImageVector,
    title: String,
    subtitle: String,
    active: Boolean,
    monoSubtitle: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit
) {
    val rim = Brush.verticalGradient(listOf(p.specularTop, p.border, Color.Transparent))
    Row(
        modifier = modifier
            .shadow(if (p.isDark) 18.dp else 12.dp, CircleShape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
            .clip(CircleShape)
            .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
            .border(0.65.dp, rim, CircleShape)
            .clickable(onClick = onClick)
            .padding(start = 10.dp, end = 14.dp, top = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        Box(
            modifier = Modifier
                .size(42.dp)
                .then(
                    if (active) {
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
            Icon(
                icon,
                contentDescription = title,
                tint = if (active) p.blueText else p.textPrimary,
                modifier = Modifier.size(19.dp)
            )
        }
        Column(modifier = Modifier.weight(1f)) {
            Text(
                title,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.SemiBold,
                color = p.textPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Text(
                subtitle,
                fontSize = if (monoSubtitle) 11.sp else 11.5.sp,
                fontFamily = if (monoSubtitle) FontFamily.Monospace else FontFamily.Default,
                color = if (active) p.textPrimary.copy(alpha = 0.82f) else p.textSecondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
        // Vertically centered status dot on the right
        Box(
            modifier = Modifier
                .size(6.5.dp)
                .clip(CircleShape)
                .background(if (active) p.blueTop else p.textSecondary.copy(alpha = 0.28f))
        )
    }
}

@Composable
private fun ScreenOffSubCard(
    p: RoutinesPalette,
    icon: ImageVector,
    title: String,
    active: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit
) {
    Row(
        modifier = modifier
            .clip(CircleShape)
            .background(p.glassSubtle)
            .border(0.6.dp, p.border, CircleShape)
            .clickable(onClick = onClick)
            .padding(start = 7.dp, end = 12.dp, top = 7.dp, bottom = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(9.dp)
    ) {
        Box(
            modifier = Modifier
                .size(34.dp)
                .then(
                    if (active) {
                        Modifier
                            .shadow(12.dp, CircleShape, ambientColor = p.blueTop, spotColor = p.blueTop)
                            .clip(CircleShape)
                            .background(Brush.verticalGradient(listOf(p.blueTop, p.blueBottom)))
                            .border(0.6.dp, Color.White.copy(alpha = 0.20f), CircleShape)
                    } else {
                        Modifier
                            .clip(CircleShape)
                            .background(if (p.isDark) Color(0x16FFFFFF) else Color(0x120F172A))
                            .border(0.5.dp, p.border, CircleShape)
                    }
                ),
            contentAlignment = Alignment.Center
        ) {
            Icon(
                icon,
                contentDescription = title,
                tint = if (active) p.blueText else p.textPrimary,
                modifier = Modifier.size(16.dp)
            )
        }
        Column(modifier = Modifier.weight(1f)) {
            Text(title, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary, maxLines = 1)
            Text(
                if (active) "Ativo" else "Desligado",
                fontSize = 10.5.sp,
                color = if (active) p.textPrimary.copy(alpha = 0.80f) else p.textSecondary,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun AnimationsDeckCard(
    p: RoutinesPalette,
    selectedType: String,
    winAnim: Float,
    transAnim: Float,
    durAnim: Float,
    showAutoSwitch: Boolean,
    autoEnabled: Boolean,
    onSelectType: (String) -> Unit,
    onSetStep: (Int) -> Unit,
    onToggleAuto: (Boolean) -> Unit
) {
    var menuExpanded by remember { mutableStateOf(false) }

    val currentVal = when (selectedType) {
        "window" -> winAnim
        "transition" -> transAnim
        "animator" -> durAnim
        else -> durAnim
    }
    val currentStep = (currentVal * 10f).roundToInt().coerceIn(1, 10)
    val typeLabel = when (selectedType) {
        "window" -> "Janela"
        "transition" -> "Transição"
        "animator" -> "Animator"
        else -> "Todos"
    }
    fun fmt(v: Float) = String.format(Locale.US, "%.1f×", v.coerceIn(0.1f, 1.0f))

    val options = listOf(
        Triple("window", "Janela", fmt(winAnim)),
        Triple("transition", "Transição", fmt(transAnim)),
        Triple("animator", "Animator", fmt(durAnim)),
        Triple("all", "Todos (3)", "sync")
    )

    RoutinesGlassCard(p, cornerRadius = 30.dp, padding = 15.dp) {
        // Header row: circular bolt orb + Animações + Dropdown pill + value pill
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Box(
                    modifier = Modifier
                        .size(24.dp)
                        .shadow(10.dp, CircleShape, ambientColor = p.blueTop, spotColor = p.blueTop)
                        .clip(CircleShape)
                        .background(Brush.verticalGradient(listOf(p.blueTop, p.blueBottom)))
                        .border(0.6.dp, Color.White.copy(alpha = 0.22f), CircleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(Icons.Rounded.Bolt, contentDescription = null, tint = p.blueText, modifier = Modifier.size(14.dp))
                }
                Text(
                    "Animações",
                    fontSize = 14.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = p.textPrimary
                )
            }

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Box {
                    Row(
                        modifier = Modifier
                            .clip(CircleShape)
                            .background(p.glassSubtle)
                            .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                            .clickable { menuExpanded = true }
                            .padding(start = 10.dp, end = 7.dp, top = 4.dp, bottom = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(3.dp)
                    ) {
                        Text(typeLabel, fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                        Icon(
                            Icons.Rounded.KeyboardArrowDown,
                            contentDescription = "Escolher tipo de animação",
                            tint = p.textSecondary,
                            modifier = Modifier.size(14.dp)
                        )
                    }

                    DropdownMenu(
                        expanded = menuExpanded,
                        onDismissRequest = { menuExpanded = false },
                        shape = RoundedCornerShape(18.dp),
                        containerColor = if (p.isDark) Color(0xF2141720) else Color(0xFAFFFFFF)
                    ) {
                        options.forEach { (key, label, subVal) ->
                            val isSelected = key == selectedType
                            DropdownMenuItem(
                                text = {
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.SpaceBetween
                                    ) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                                        ) {
                                            Text(
                                                label,
                                                fontSize = 13.sp,
                                                fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                                                color = if (isSelected) p.blueTop else p.textPrimary
                                            )
                                            if (isSelected) {
                                                Icon(
                                                    Icons.Rounded.Check,
                                                    contentDescription = null,
                                                    tint = p.blueTop,
                                                    modifier = Modifier.size(14.dp)
                                                )
                                            }
                                        }
                                        Spacer(Modifier.width(14.dp))
                                        Text(
                                            subVal,
                                            fontSize = 11.5.sp,
                                            fontFamily = FontFamily.Monospace,
                                            fontWeight = FontWeight.SemiBold,
                                            color = if (isSelected) p.blueTop else p.textSecondary
                                        )
                                    }
                                },
                                onClick = {
                                    menuExpanded = false
                                    onSelectType(key)
                                }
                            )
                        }
                    }
                }

                Box(
                    modifier = Modifier
                        .clip(CircleShape)
                        .background(p.blueTop.copy(alpha = 0.24f))
                        .border(0.6.dp, p.blueTop.copy(alpha = 0.35f), CircleShape)
                        .padding(horizontal = 9.dp, vertical = 3.5.dp)
                ) {
                    Text(
                        String.format(Locale.US, "%.1f×", currentStep / 10f),
                        fontSize = 11.5.sp,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        color = if (p.isDark) p.blueText else p.blueBottom
                    )
                }
            }
        }

        Spacer(Modifier.height(11.dp))

        // Stepped 10-bar pill slider: round − | [1..10 tap/drag] | round +
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .background(p.glassSubtle)
                    .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                    .clickable { onSetStep((currentStep - 1).coerceAtLeast(1)) },
                contentAlignment = Alignment.Center
            ) {
                Text("−", fontSize = 17.sp, fontWeight = FontWeight.Medium, color = p.textPrimary)
            }

            Row(
                modifier = Modifier
                    .weight(1f)
                    .height(34.dp)
                    .clip(CircleShape)
                    .background(p.glassSubtle)
                    .border(0.6.dp, p.border, CircleShape)
                    .pointerInput(selectedType) {
                        detectTapGestures { offset ->
                            val idx = ((offset.x / size.width.coerceAtLeast(1)) * 10f).toInt().coerceIn(0, 9) + 1
                            onSetStep(idx)
                        }
                    }
                    .pointerInput(selectedType) {
                        detectHorizontalDragGestures { change, _ ->
                            val idx = ((change.position.x / size.width.coerceAtLeast(1)) * 10f).toInt().coerceIn(0, 9) + 1
                            onSetStep(idx)
                        }
                    }
                    .padding(horizontal = 6.dp, vertical = 5.dp),
                horizontalArrangement = Arrangement.spacedBy(3.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                for (i in 1..10) {
                    val isFilled = i <= currentStep
                    val isHead = i == currentStep
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .height(if (isHead) 23.dp else 20.dp)
                            .clip(CircleShape)
                            .then(
                                when {
                                    isHead -> Modifier
                                        .background(Brush.verticalGradient(listOf(Color(0xFF709AE0), p.blueBottom)))
                                        .border(0.6.dp, Color.White.copy(alpha = 0.28f), CircleShape)
                                    isFilled -> Modifier
                                        .background(Brush.verticalGradient(listOf(p.blueTop, p.blueBottom)))
                                    else -> Modifier
                                        .background(if (p.isDark) Color(0x18FFFFFF) else Color(0x160F172A))
                                }
                            )
                    )
                }
            }

            Box(
                modifier = Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .background(p.glassSubtle)
                    .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                    .clickable { onSetStep((currentStep + 1).coerceAtMost(10)) },
                contentAlignment = Alignment.Center
            ) {
                Text("+", fontSize = 17.sp, fontWeight = FontWeight.Medium, color = p.textPrimary)
            }
        }

        // Ticks: 0.1 — 0.5 — 1.0
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 44.dp, end = 44.dp, top = 5.dp),
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text("0.1", fontSize = 9.5.sp, fontFamily = FontFamily.Monospace, color = p.textSecondary)
            Text("0.5", fontSize = 9.5.sp, fontFamily = FontFamily.Monospace, color = p.textSecondary)
            Text("1.0", fontSize = 9.5.sp, fontFamily = FontFamily.Monospace, color = p.textSecondary)
        }

        if (showAutoSwitch) {
            Spacer(Modifier.height(10.dp))
            HorizontalDivider(thickness = 0.6.dp, color = p.border)
            Spacer(Modifier.height(10.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Auto em app", fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                    Text("0.3× em apps • 0× na One UI Home", fontSize = 11.sp, color = p.textSecondary)
                }
                RoutinesSwitch(p, autoEnabled, onToggleAuto)
            }
        }
    }
}

@Composable
internal fun RoutinesGlassCard(
    p: RoutinesPalette,
    modifier: Modifier = Modifier,
    cornerRadius: Dp = 30.dp,
    padding: Dp = 16.dp,
    content: @Composable ColumnScope.() -> Unit
) {
    val shape = RoundedCornerShape(cornerRadius)
    Column(
        modifier = modifier
            .fillMaxWidth()
            .shadow(if (p.isDark) 18.dp else 12.dp, shape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
            .clip(shape)
            .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
            .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border, Color.Transparent)), shape)
            .padding(padding),
        content = content
    )
}

@Composable
private fun RoutinesSegmented(
    p: RoutinesPalette,
    options: List<Pair<String, String>>,
    selectedKey: String,
    onSelect: (String) -> Unit
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(CircleShape)
            .background(p.glassSubtle)
            .border(0.65.dp, p.border, CircleShape)
            .padding(4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        options.forEach { (key, label) ->
            val active = key == selectedKey
            val txtColor by animateColorAsState(if (active) p.blueText else p.textSecondary, tween(180), label = "seg")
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
                    .padding(vertical = 9.dp),
                contentAlignment = Alignment.Center
            ) {
                Text(label, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = txtColor)
            }
        }
    }
}

@Composable
private fun RoutinesSwitch(p: RoutinesPalette, checked: Boolean, onChange: (Boolean) -> Unit) {
    val track by animateColorAsState(if (checked) p.green else Color(0x4D78808E), tween(200), label = "sw")
    Box(
        modifier = Modifier
            .size(width = 46.dp, height = 27.dp)
            .clip(CircleShape)
            .background(track)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null
            ) { onChange(!checked) }
            .padding(2.5.dp),
        contentAlignment = if (checked) Alignment.CenterEnd else Alignment.CenterStart
    ) {
        Box(
            modifier = Modifier
                .size(22.dp)
                .shadow(4.dp, CircleShape)
                .clip(CircleShape)
                .background(Color.White)
        )
    }
}
