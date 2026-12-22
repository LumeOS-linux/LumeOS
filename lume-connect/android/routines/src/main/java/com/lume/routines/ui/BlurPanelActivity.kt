package com.lume.routines.ui

import android.content.Intent
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.lifecycleScope
import com.lume.brand.Lume
import com.lume.brand.LumeTheme
import com.lume.routines.routines

/** The routines' controls over whatever is on screen, blurred behind by the system. From the tile and the widget. */
class BlurPanelActivity : ComponentActivity() {
    private lateinit var model: RoutinesModel

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val clear = android.graphics.Color.TRANSPARENT
        enableEdgeToEdge(SystemBarStyle.dark(clear), SystemBarStyle.dark(clear))
        window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
        window.attributes = window.attributes.apply { blurBehindRadius = 76 }

        val runtime = routines
        model = RoutinesModel(this, runtime, lifecycleScope) {
            // The app's own screen has the health page.
            packageManager.getLaunchIntentForPackage(packageName)
                ?.putExtra(EXTRA_PAGE, PAGE_HEALTH)
                ?.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
                ?.let(::startActivity)
            finish()
        }
        setContent {
            val prefs by runtime.store.state.collectAsStateWithLifecycle()
            val handover by runtime.handover.state.collectAsStateWithLifecycle()
            val old by runtime.handover.oldAppInstalled.collectAsStateWithLifecycle()
            val now by model.now.collectAsStateWithLifecycle()
            LumeTheme { PanelSheet(RoutinesUi(prefs, handover, old, now), model, ::finish) }
        }
    }

    override fun onResume() {
        super.onResume()
        model.refresh()
    }

    companion object {
        /** On the app's launch intent: the page to open. */
        const val EXTRA_PAGE = "lume.page"
        const val PAGE_HEALTH = "health"
    }
}

@Composable
fun PanelSheet(ui: RoutinesUi, act: RoutinesActions, close: () -> Unit) {
    val c = Lume.colors
    Box(
        Modifier
            .fillMaxSize()
            .clickable(remember { MutableInteractionSource() }, null, onClickLabel = "Fechar", onClick = close)
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(12.dp),
        contentAlignment = Alignment.BottomCenter,
    ) {
        Column(
            Modifier
                .widthIn(max = 480.dp)
                .fillMaxWidth()
                .clip(RoundedCornerShape(34.dp))
                .background(c.bg.copy(alpha = if (c.dark) 0.72f else 0.8f))
                // Taps between the cards are not taps outside.
                .pointerInput(Unit) { detectTapGestures {} }
                .verticalScroll(rememberScrollState())
                .padding(start = 14.dp, end = 14.dp, top = 8.dp, bottom = 14.dp),
        ) {
            Row(
                Modifier.fillMaxWidth().padding(start = 6.dp, bottom = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    "Painel", Modifier.semantics { heading() }, fontSize = 22.sp, lineHeight = 28.sp,
                    fontWeight = FontWeight.Bold, letterSpacing = (-0.6).sp, color = c.fg,
                )
                Box(
                    Modifier.clip(CircleShape).clickable(role = Role.Button, onClick = close).heightIn(min = 48.dp).padding(horizontal = 14.dp),
                    contentAlignment = Alignment.Center,
                ) { Text("Fechar", fontSize = 14.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold, color = c.accent) }
            }
            PanelCards(ui, act)
        }
    }
}
