package com.lume.connect.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.lume.brand.LUME_WIDE_DP
import com.lume.brand.LumeScaffold
import com.lume.brand.LumeSection
import com.lume.brand.LumeTab
import com.lume.routines.ui.RoutinesScreen

private val TABS = listOf(
    LumeTab("Início", com.lume.brand.R.drawable.ic_lume_mono, isMark = true),
    LumeTab("Rotinas", LumeSection.ROUTINES.glyph),
    LumeTab("Ajustes", LumeSection.SETTINGS.glyph),
)

/** The app: three tabs, and the pages over them. [wide]: null = by the window. */
@Composable
fun LumeShell(ui: LumeUi, act: LumeActions, wide: Boolean? = null) {
    BackHandler(ui.page != null || ui.tab != Tab.HOME) { act.back() }
    val kept = rememberSaveableStateHolder()
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val rail = wide ?: (maxWidth >= LUME_WIDE_DP.dp)
        LumeScaffold(
            tabs = TABS,
            selected = ui.tab.ordinal,
            onSelect = { act.tab(Tab.entries[it]) },
            wide = rail,
            modifier = Modifier.fillMaxSize(),
            navModifier = {
                if (rail) {
                    Modifier.align(Alignment.CenterStart)
                        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Start))
                        .padding(start = 22.dp)
                } else {
                    // The bars only: the keyboard covers the navigation instead of lifting it.
                    Modifier.align(Alignment.BottomCenter)
                        .windowInsetsPadding(WindowInsets.systemBars.only(WindowInsetsSides.Bottom))
                        .padding(bottom = 14.dp)
                }
            },
        ) {
            Crossfade(ui.tab to ui.page, animationSpec = tween(140), label = "screen") { (tab, page) ->
                // Each screen keeps its scroll and what was open while another shows.
                kept.SaveableStateProvider("$tab/$page") {
                    Box(Modifier.fillMaxSize()) {
                        when (page) {
                            Page.CLIPBOARD -> ClipboardPage(ui, act, rail)
                            Page.UNIVERSAL -> UniversalPage(ui, act, rail)
                            Page.HEALTH -> HealthPage(ui, act, rail)
                            Page.CONNECTION -> ConnectionPage(ui, act, rail)
                            Page.CONSOLE -> ConsolePage(ui, act, rail)
                            null -> when (tab) {
                                Tab.HOME -> HomeScreen(ui, act, rail)
                                Tab.ROUTINES -> RoutinesScreen(ui.routines, act.routines, rail)
                                Tab.SETTINGS -> SettingsScreen(ui, act, rail)
                            }
                        }
                    }
                }
            }
        }
    }
}
