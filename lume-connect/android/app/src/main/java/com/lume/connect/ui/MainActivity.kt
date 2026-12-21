package com.lume.connect.ui

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.Computer
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Hub
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Shield
import androidx.compose.material.icons.outlined.Smartphone
import androidx.compose.material.icons.outlined.TabletAndroid
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material.icons.outlined.TextFields
import androidx.compose.material.icons.outlined.WarningAmber
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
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
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.connect.LumeApp
import com.lume.connect.health.CheckState
import com.lume.connect.health.HealthCheckItem
import com.lume.connect.service.LumeForegroundService
import com.lume.connect.shizuku.ShizukuStatus
import com.lume.connect.sidecar.SidecarActivity
import com.lume.connect.sidecar.SidecarTransport
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (com.lume.connect.BuildConfig.APPLICATION_ID == "com.lume.connect") {
            LumeForegroundService.ensureRunning(this)
        }
        val app = application as LumeApp
        setContent {
            val dark = isSystemInDarkTheme()
            val palette = rememberLumePalette(dark)
            MaterialTheme(
                colorScheme = if (dark) {
                    darkColorScheme(
                        primary = palette.blueTop,
                        background = palette.bg,
                        surface = palette.glassStrong
                    )
                } else {
                    lightColorScheme(
                        primary = palette.blueTop,
                        background = palette.bg,
                        surface = palette.glassStrong
                    )
                }
            ) {
                LumeConnectShell(app, palette)
            }
        }
    }
}

@Composable
private fun LumeConnectShell(app: LumeApp, p: LumePalette) {
    var tab by remember { mutableIntStateOf(0) }
    val conn by app.connectionManager.connectionState.collectAsState()
    val headerTitle = when (tab) {
        0 -> "Lume Connect"
        1 -> "Saúde"
        else -> "Ajustes"
    }
    val headerSubtitle = when (tab) {
        0 -> "${conn.onlineDevices.size} dispositivos online"
        1 -> "Diagnóstico do ecossistema"
        else -> "Relay WSS, Tailscale e BT PAN"
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(p.bg)
    ) {
        DragToComputerAsk(p) { tab = 1 }

        // Pure OLED #000000 background (zero ambient mesh glow)
        when (tab) {
            0 -> ConnectTab(app, p, headerTitle, headerSubtitle)
            1 -> HealthTab(app, p, headerTitle, headerSubtitle)
            else -> SettingsTab(app, p, headerTitle, headerSubtitle)
        }

        // Subtle Top Status-Bar Fade Mask
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(48.dp)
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
                .height(116.dp)
                .align(Alignment.BottomCenter)
                .background(
                    Brush.verticalGradient(
                        0f to Color.Transparent,
                        0.45f to p.bg.copy(alpha = 0.78f),
                        1f to p.bg.copy(alpha = 0.98f)
                    )
                )
        )

        // One UI 9.5 Compact Floating Pill Dock + Detached Circular Sync FAB
        Row(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .padding(horizontal = 24.dp, vertical = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            FloatingDock(
                p = p,
                selectedTab = tab,
                onSelect = { tab = it }
            )
            Box(
                modifier = Modifier
                    .size(48.dp)
                    .shadow(18.dp, CircleShape, ambientColor = p.blueBottom, spotColor = p.blueBottom)
                    .clip(CircleShape)
                    .background(Brush.verticalGradient(listOf(p.blueTop, p.blueBottom)))
                    .border(0.65.dp, Color.White.copy(alpha = 0.22f), CircleShape)
                    .clickable { app.connectionManager.restart() },
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    Icons.Outlined.Refresh,
                    contentDescription = "Reconectar",
                    tint = p.blueText,
                    modifier = Modifier.size(20.dp)
                )
            }
        }
    }
}

/**
 * Asks once, on the app's own screen, for "Display over other apps", saying what it is for
 * (dragging files from this device to the computer). Either answer is final here; the Health
 * tab keeps the switch.
 */
@Composable
private fun DragToComputerAsk(p: LumePalette, onAllowed: () -> Unit) {
    val ctx = LocalContext.current
    val drag = com.lume.connect.universal.DragToComputer
    var show by remember { mutableStateOf(drag.shouldAsk(ctx)) }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { onAllowed() }
    if (!show) return
    androidx.compose.material3.AlertDialog(
        onDismissRequest = {
            drag.asked(ctx)
            show = false
        },
        containerColor = p.glassStrong,
        title = {
            Text(
                androidx.compose.ui.res.stringResource(com.lume.connect.universal.R.string.universal_overlay_title),
                color = p.textPrimary,
                fontWeight = FontWeight.SemiBold
            )
        },
        text = {
            Text(
                androidx.compose.ui.res.stringResource(com.lume.connect.universal.R.string.universal_overlay_why),
                color = p.textSecondary,
                fontSize = 13.5.sp
            )
        },
        confirmButton = {
            androidx.compose.material3.TextButton(onClick = {
                drag.asked(ctx)
                show = false
                runCatching { launcher.launch(drag.settingsIntent(ctx)) }
            }) {
                Text(androidx.compose.ui.res.stringResource(com.lume.connect.universal.R.string.universal_overlay_allow), color = p.blueAccent)
            }
        },
        dismissButton = {
            androidx.compose.material3.TextButton(onClick = {
                drag.asked(ctx)
                show = false
            }) {
                Text(androidx.compose.ui.res.stringResource(com.lume.connect.universal.R.string.universal_overlay_later), color = p.textSecondary)
            }
        }
    )
}

@Composable
private fun OneUiConnectHero(
    p: LumePalette,
    title: String,
    subtitle: String,
    connected: Boolean,
    transport: String,
    onStatusClick: () -> Unit
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 26.dp, bottom = 8.dp, start = 4.dp, end = 4.dp),
        verticalAlignment = Alignment.Bottom,
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                title,
                fontSize = 31.sp,
                fontWeight = FontWeight.Normal,
                letterSpacing = (-0.8).sp,
                color = p.textPrimary
            )
            Spacer(Modifier.height(3.dp))
            Text(
                subtitle,
                fontSize = 13.sp,
                color = p.textSecondary
            )
        }
        Row(
            modifier = Modifier
                .shadow(12.dp, CircleShape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
                .clip(CircleShape)
                .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
                .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
                .clickable(onClick = onStatusClick)
                .padding(horizontal = 12.dp, vertical = 7.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(if (connected) p.green else p.amber)
            )
            Text(
                if (connected) "${transport.uppercase()} • ON" else "Offline",
                fontSize = 11.5.sp,
                fontWeight = FontWeight.SemiBold,
                color = p.textPrimary
            )
        }
    }
}

@Composable
private fun FloatingDock(
    p: LumePalette,
    selectedTab: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier
) {
    val items = listOf(
        Triple(0, "Conectar", Icons.Outlined.Hub),
        Triple(1, "Saúde", Icons.Outlined.Shield),
        Triple(2, "Ajustes", Icons.Outlined.Settings)
    )
    Row(
        modifier = modifier
            .shadow(22.dp, CircleShape, ambientColor = p.shadowAmbient, spotColor = p.shadowSpot)
            .clip(CircleShape)
            .background(Brush.verticalGradient(listOf(p.cardTop, p.cardBottom)))
            .border(0.65.dp, Brush.verticalGradient(listOf(p.specularTop, p.border)), CircleShape)
            .padding(5.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        items.forEach { (idx, label, icon) ->
            val active = idx == selectedTab
            DockItem(
                p = p,
                label = label,
                icon = icon,
                active = active
            ) { onSelect(idx) }
        }
    }
}

@Composable
private fun DockItem(
    p: LumePalette,
    label: String,
    icon: ImageVector,
    active: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit
) {
    Row(
        modifier = modifier
            .clip(CircleShape)
            .then(
                if (active) {
                    Modifier
                        .background(p.blueSoft)
                        .border(0.6.dp, p.blueTop.copy(alpha = 0.40f), CircleShape)
                } else {
                    Modifier
                }
            )
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick
            )
            .padding(horizontal = if (active) 16.dp else 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Icon(
            icon,
            contentDescription = label,
            tint = if (active) p.blueAccent else p.textSecondary,
            modifier = Modifier.size(19.dp)
        )
        if (active) {
            Text(
                label,
                fontSize = 12.sp,
                fontWeight = FontWeight.SemiBold,
                color = p.blueAccent
            )
        }
    }
}

@Composable
private fun ConnectTab(app: LumeApp, p: LumePalette, title: String, subtitle: String) {
    val conn by app.connectionManager.connectionState.collectAsState()
    val clips by app.connectionManager.clipHistory.collectAsState()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var clipEnabled by remember { mutableStateOf(app.settings.load().clipSyncEnabled) }
    var selectedHeadset by remember { mutableStateOf(conn.headsetWith.ifBlank { "pc" }) }
    var headsetMsg by remember { mutableStateOf<String?>(null) }
    var sidecarMode by remember { mutableStateOf("extend") }
    var sidecarPlacement by remember { mutableStateOf("right") }
    // The choice kept on the tablet, also one the host sent back while this screen was behind.
    remember { SidecarTransport.load(context) }
    val sidecarTransport by SidecarTransport.state.collectAsState()

    LazyColumn(
        contentPadding = PaddingValues(top = 46.dp, bottom = 112.dp, start = 16.dp, end = 16.dp),
        verticalArrangement = Arrangement.spacedBy(13.dp)
    ) {
        item {
            OneUiConnectHero(p, title, subtitle, conn.connected, conn.transport) {
                app.connectionManager.restart()
            }
        }
        // 1. Dispositivos Online
        item {
            GlassCard(p) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Dispositivos", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                    SoberStatusPill(
                        "${conn.onlineDevices.size} online",
                        if (conn.connected) p.green else p.textSecondary,
                        if (conn.connected) p.greenSoft else p.glassSubtle
                    )
                }
                Spacer(Modifier.height(10.dp))
                if (conn.onlineDevices.isEmpty()) {
                    Text(
                        if (conn.connected) "Aguardando outros aparelhos no relay…" else conn.statusLabel,
                        fontSize = 13.sp,
                        color = p.textSecondary
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        conn.onlineDevices.forEach { peer ->
                            val icon = when (peer.role) {
                                "desktop" -> Icons.Outlined.Computer
                                else -> if (peer.deviceId == "tab" || peer.deviceId == "tablet") Icons.Outlined.TabletAndroid else Icons.Outlined.Smartphone
                            }
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(CircleShape)
                                    .background(p.glassSubtle)
                                    .border(0.6.dp, p.border, CircleShape)
                                    .padding(start = 8.dp, end = 12.dp, top = 8.dp, bottom = 8.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                IconOrb(p, lit = peer.role == "desktop", size = 36.dp) {
                                    Icon(
                                        icon,
                                        contentDescription = null,
                                        tint = if (peer.role == "desktop") p.blueText else p.textPrimary,
                                        modifier = Modifier.size(17.dp)
                                    )
                                }
                                Spacer(Modifier.width(11.dp))
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(peer.name, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                                    Text("${peer.deviceId} • ${peer.role}", fontSize = 11.5.sp, color = p.textSecondary)
                                }
                                SoberStatusPill("Online", p.green, p.greenSoft)
                            }
                        }
                    }
                }
            }
        }

        // 1.5 Lume Sidecar (Native Virtual Display + Touch / S-Pen)
        item {
            GlassCard(p) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Lume Sidecar", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                        Text(
                            "Tela virtual no Hyprland com touch 10 dedos + S-Pen (USB / LAN / Tailscale)",
                            fontSize = 11.5.sp,
                            color = p.textSecondary
                        )
                    }
                    SoberStatusPill("HEVC", p.blueAccent, p.blueSoft)
                }
                Spacer(Modifier.height(10.dp))
                SoberSegmentedControl(
                    p = p,
                    options = listOf("extend" to "Estender", "mirror" to "Espelhar"),
                    selectedKey = sidecarMode,
                    onSelect = { sidecarMode = it }
                )
                if (sidecarMode == "extend") {
                    Spacer(Modifier.height(8.dp))
                    SoberSegmentedControl(
                        p = p,
                        options = listOf("right" to "Direita", "left" to "Esquerda", "above" to "Acima"),
                        selectedKey = sidecarPlacement,
                        onSelect = { sidecarPlacement = it }
                    )
                }
                Spacer(Modifier.height(8.dp))
                // Cable only, Wi-Fi only or whichever answers; also set from the desktop's Settings.
                SoberSegmentedControl(
                    p = p,
                    options = SidecarTransport.Choice.entries.map { it.key to it.label },
                    selectedKey = sidecarTransport.choice.key,
                    onSelect = { key ->
                        SidecarTransport.Choice.of(key)?.let { SidecarTransport.choose(context, it) }
                    }
                )
                Spacer(Modifier.height(10.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(CircleShape)
                        .background(Brush.horizontalGradient(listOf(p.blueTop, p.blueAccent)))
                        .clickable {
                            // The paired token and hosts (USB first, then the paired desktop) are
                            // the Sidecar's own (SidecarTargets): nothing of them in the intent.
                            SidecarActivity.launch(
                                context = context,
                                mode = sidecarMode,
                                placement = sidecarPlacement
                            )
                        }
                        .padding(vertical = 11.dp),
                    contentAlignment = Alignment.Center
                ) {
                    Text(
                        if (sidecarMode == "extend") "Estender Desktop para esta Tela" else "Espelhar Desktop",
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = Color.White
                    )
                }
            }
        }

        // 2. Shared Headset Segmented Switcher
        item {
            GlassCard(p) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Headset Switch", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                    Text(
                        headsetMsg ?: if (conn.headsetWith.isNotBlank()) "On ${conn.headsetWith}" else "Quick switch",
                        fontSize = 12.sp,
                        color = p.textSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Spacer(Modifier.height(10.dp))
                SoberSegmentedControl(
                    p = p,
                    options = listOf("pc" to "PC", "phone" to "Phone", "tablet" to "Tablet"),
                    selectedKey = selectedHeadset,
                    onSelect = { id ->
                        selectedHeadset = id
                        scope.launch {
                            headsetMsg = "Switching…"
                            val res = app.connectionManager.switchHeadset(id)
                            headsetMsg = if (res.contains("\"ok\":true")) "Connected to $id" else "Failed"
                        }
                    }
                )
            }
        }

        // 3. ClipSync Feed
        item {
            GlassCard(p) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("ClipSync", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                    SoberSwitch(p, checked = clipEnabled) { next ->
                        clipEnabled = next
                        app.settings.save(app.settings.load().copy(clipSyncEnabled = next))
                    }
                }
                Spacer(Modifier.height(10.dp))
                if (clips.isEmpty()) {
                    Text(
                        "Copie texto ou imagem no PC ou aqui para sincronizar automaticamente.",
                        fontSize = 12.5.sp,
                        color = p.textSecondary
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        clips.take(12).forEach { clip ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(CircleShape)
                                    .background(p.glassSubtle)
                                    .border(0.6.dp, p.border, CircleShape)
                                    .padding(start = 8.dp, end = 14.dp, top = 8.dp, bottom = 8.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                IconOrb(p, size = 36.dp) {
                                    Icon(
                                        if (clip.secret) Icons.Outlined.Lock else Icons.Outlined.TextFields,
                                        contentDescription = null,
                                        tint = p.textPrimary,
                                        modifier = Modifier.size(16.dp)
                                    )
                                }
                                Spacer(Modifier.width(11.dp))
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        clip.preview,
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.Medium,
                                        color = p.textPrimary,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis
                                    )
                                    Text(
                                        "${if (clip.direction == "in") "↓ de" else "↑ para"} ${clip.peer}",
                                        fontSize = 11.sp,
                                        color = p.textSecondary
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HealthTab(app: LumeApp, p: LumePalette, title: String, subtitle: String) {
    val ctx = LocalContext.current
    val clipboard = LocalClipboardManager.current
    val scope = rememberCoroutineScope()
    var report by remember { mutableStateOf(app.healthChecker.evaluate()) }
    var busyMsg by remember { mutableStateOf<String?>(null) }

    val notifLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { report = app.healthChecker.evaluate() }
    val overlayLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { report = app.healthChecker.evaluate() }

    LaunchedEffect(Unit) { report = app.healthChecker.evaluate() }

    val conn by app.connectionManager.connectionState.collectAsState()
    val okCount = report.items.count { it.state == CheckState.OK }
    val pct = if (report.items.isEmpty()) 100 else (okCount * 100 / report.items.size)

    LazyColumn(
        contentPadding = PaddingValues(top = 46.dp, bottom = 112.dp, start = 16.dp, end = 16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        item {
            OneUiConnectHero(p, title, subtitle, conn.connected, conn.transport) {
                report = app.healthChecker.evaluate()
            }
        }
        item {
            GlassCard(p) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(modifier = Modifier.size(60.dp), contentAlignment = Alignment.Center) {
                        Canvas(modifier = Modifier.fillMaxSize()) {
                            val stroke = Stroke(width = 5.5.dp.toPx(), cap = StrokeCap.Round)
                            drawArc(
                                color = p.glassSubtle,
                                startAngle = 0f,
                                sweepAngle = 360f,
                                useCenter = false,
                                style = stroke
                            )
                            drawArc(
                                color = if (report.allCriticalOk) p.green else p.amber,
                                startAngle = -90f,
                                sweepAngle = 360f * (pct / 100f),
                                useCenter = false,
                                style = stroke
                            )
                        }
                        Text("$pct%", fontSize = 13.sp, fontWeight = FontWeight.Bold, color = p.textPrimary)
                    }
                    Spacer(Modifier.width(16.dp))
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            if (report.allCriticalOk) "Sistema íntegro" else "Atenção necessária",
                            fontSize = 16.sp,
                            fontWeight = FontWeight.Bold,
                            color = p.textPrimary
                        )
                        Spacer(Modifier.height(2.dp))
                        Text(
                            "Shizuku uid=2000 compartilhado via assinatura com seus satélites.",
                            fontSize = 12.sp,
                            color = p.textSecondary
                        )
                    }
                    IconButton(onClick = { report = app.healthChecker.evaluate() }) {
                        Icon(Icons.Outlined.Refresh, contentDescription = "Atualizar", tint = p.textSecondary)
                    }
                }
                Spacer(Modifier.height(14.dp))
                SoberPrimaryButton(
                    p = p,
                    label = busyMsg ?: "Corrigir tudo via Shizuku",
                    enabled = report.shizukuStatus == ShizukuStatus.READY,
                    onClick = {
                        scope.launch {
                            busyMsg = "Aplicando auto-reparo…"
                            val res = app.shizukuManager.autoFixAll()
                            busyMsg = if (res.isSuccess) "✓ Core + Satélites verificados" else "Erro: ${res.exceptionOrNull()?.message}"
                            report = app.healthChecker.evaluate()
                        }
                    }
                )
            }
        }

        items(report.items) { item ->
            HealthRowCard(p, item) {
                when (item.id) {
                    "shizuku" -> {
                        if (report.shizukuStatus == ShizukuStatus.NEEDS_PERMISSION) {
                            app.shizukuManager.requestPermission()
                        } else {
                            ctx.packageManager.getLaunchIntentForPackage("moe.shizuku.privileged.api")
                                ?.let { ctx.startActivity(it) }
                        }
                    }
                    "notif" -> {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                            notifLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                        }
                    }
                    "overlay" -> runCatching {
                        overlayLauncher.launch(com.lume.connect.universal.DragToComputer.settingsIntent(ctx))
                    }
                    "battery" -> {
                        val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
                            data = Uri.parse("package:${ctx.packageName}")
                        }
                        runCatching { ctx.startActivity(intent) }
                    }
                }
            }
        }

        item {
            GlassCard(p, cornerRadius = 24.dp, padding = 14.dp) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Outlined.Terminal, contentDescription = null, tint = p.textSecondary, modifier = Modifier.size(17.dp))
                    Spacer(Modifier.width(8.dp))
                    Text("Fallback ADB via PC", fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary, modifier = Modifier.weight(1f))
                    IconButton(onClick = { clipboard.setText(AnnotatedString(report.adbSetupCommand)) }, modifier = Modifier.size(32.dp)) {
                        Icon(Icons.Outlined.ContentCopy, contentDescription = "Copiar", tint = p.blueAccent, modifier = Modifier.size(16.dp))
                    }
                }
                Spacer(Modifier.height(6.dp))
                Text(
                    report.adbSetupCommand,
                    fontFamily = FontFamily.Monospace,
                    fontSize = 11.sp,
                    color = p.textSecondary
                )
            }
        }
    }
}

@Composable
private fun HealthRowCard(p: LumePalette, item: HealthCheckItem, onAction: () -> Unit) {
    val tint = when (item.state) {
        CheckState.OK -> p.green
        CheckState.WARN -> p.amber
        CheckState.ERROR -> p.red
    }
    val icon = when (item.state) {
        CheckState.OK -> Icons.Outlined.CheckCircle
        CheckState.WARN -> Icons.Outlined.WarningAmber
        CheckState.ERROR -> Icons.Outlined.ErrorOutline
    }
    GlassCard(p, cornerRadius = 22.dp, padding = 13.dp) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconOrb(p) {
                Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(18.dp))
            }
            Spacer(Modifier.width(12.dp))
            Column(modifier = Modifier.weight(1f)) {
                Text(item.title, fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                Text(item.detail, fontSize = 11.5.sp, color = p.textSecondary)
            }
            if (item.actionLabel != null) {
                SoberStatusPill(
                    text = item.actionLabel,
                    fg = p.blueText,
                    bg = p.blueBottom,
                    modifier = Modifier.clickable(onClick = onAction)
                )
            } else {
                SoberStatusPill("OK", p.green, p.greenSoft)
            }
        }
    }
}

@Composable
private fun SettingsTab(app: LumeApp, p: LumePalette, title: String, subtitle: String) {
    val conn by app.connectionManager.connectionState.collectAsState()
    val scope = rememberCoroutineScope()
    val initial = remember { app.settings.load() }
    var deviceId by remember { mutableStateOf(initial.deviceId) }
    var deviceName by remember { mutableStateOf(initial.deviceName) }
    var token by remember { mutableStateOf(initial.token) }
    var relayWssUrl by remember { mutableStateOf(initial.relayWssUrl) }
    var tailscaleWsUrl by remember { mutableStateOf(initial.tailscaleWsUrl) }
    var hubBtMac by remember { mutableStateOf(initial.hubBtMac) }
    var headsetMac by remember { mutableStateOf(initial.headsetMac) }
    var clipEnabled by remember { mutableStateOf(initial.clipSyncEnabled) }
    var savedMsg by remember { mutableStateOf<String?>(null) }

    var shellCmd by remember { mutableStateOf("id") }
    var shellOut by remember { mutableStateOf("") }

    val tfColors = OutlinedTextFieldDefaults.colors(
        focusedBorderColor = p.blueTop,
        unfocusedBorderColor = p.border,
        focusedTextColor = p.textPrimary,
        unfocusedTextColor = p.textPrimary,
        focusedLabelColor = p.blueAccent,
        unfocusedLabelColor = p.textSecondary
    )

    LazyColumn(
        contentPadding = PaddingValues(top = 46.dp, bottom = 112.dp, start = 16.dp, end = 16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        item {
            OneUiConnectHero(p, title, subtitle, conn.connected, conn.transport) {
                app.connectionManager.restart()
            }
        }
        item {
            GlassCard(p) {
                Text("Conexão & identidade", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = p.textPrimary)
                Spacer(Modifier.height(10.dp))
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(value = deviceId, onValueChange = { deviceId = it }, label = { Text("Device ID") }, colors = tfColors, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = deviceName, onValueChange = { deviceName = it }, label = { Text("Nome do aparelho") }, colors = tfColors, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = token, onValueChange = { token = it }, label = { Text("Token compartilhado") }, colors = tfColors, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = relayWssUrl, onValueChange = { relayWssUrl = it }, label = { Text("VPS Relay WSS URL") }, colors = tfColors, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = tailscaleWsUrl, onValueChange = { tailscaleWsUrl = it }, label = { Text("Tailscale WS URL") }, colors = tfColors, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = hubBtMac, onValueChange = { hubBtMac = it }, label = { Text("Desktop Bluetooth MAC") }, colors = tfColors, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = headsetMac, onValueChange = { headsetMac = it }, label = { Text("Headset Bluetooth MAC") }, colors = tfColors, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth())
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text("ClipSync automático", fontSize = 13.5.sp, fontWeight = FontWeight.Medium, color = p.textPrimary, modifier = Modifier.weight(1f))
                        SoberSwitch(p, clipEnabled) { clipEnabled = it }
                    }
                    SoberPrimaryButton(p, label = savedMsg ?: "Salvar e reconectar", onClick = {
                        app.settings.save(
                            initial.copy(
                                deviceId = deviceId,
                                deviceName = deviceName,
                                token = token,
                                relayWssUrl = relayWssUrl,
                                tailscaleWsUrl = tailscaleWsUrl,
                                hubBtMac = hubBtMac,
                                headsetMac = headsetMac,
                                clipSyncEnabled = clipEnabled
                            )
                        )
                        app.connectionManager.restart()
                        savedMsg = "✓ Salvo e reconectando"
                    })
                }
            }
        }

        item {
            GlassCard(p) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("CONSOLE UID=2000", fontSize = 11.sp, fontWeight = FontWeight.Bold, letterSpacing = 0.8.sp, color = p.textSecondary)
                    SoberStatusPill("Shell", p.textSecondary, p.glassSubtle)
                }
                Spacer(Modifier.height(10.dp))
                OutlinedTextField(
                    value = shellCmd,
                    onValueChange = { shellCmd = it },
                    label = { Text("Comando") },
                    colors = tfColors,
                    shape = RoundedCornerShape(14.dp),
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(Modifier.height(8.dp))
                SoberPrimaryButton(p, label = "Executar", onClick = {
                    scope.launch {
                        shellOut = app.shizukuManager.exec(shellCmd).getOrElse { "ERROR: ${it.message}" }
                    }
                })
                if (shellOut.isNotEmpty()) {
                    Spacer(Modifier.height(10.dp))
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(16.dp))
                            .background(Color(0xC8080A0E))
                            .border(0.7.dp, p.border, RoundedCornerShape(16.dp))
                            .padding(12.dp)
                    ) {
                        Text(
                            shellOut,
                            fontFamily = FontFamily.Monospace,
                            fontSize = 11.5.sp,
                            color = Color(0xFFCBD5E1)
                        )
                    }
                }
            }
        }
    }
}
