package com.lume.brand

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

/** Lume's colours, light or dark. Read them with [Lume.colors]. */
@Immutable
data class LumeColors(
    val dark: Boolean,
    val bg: Color,
    val card: Color,
    val fg: Color,
    val sub: Color,
    val line: Color,
    /** Empty tracks, chips, the selected tab. */
    val fill: Color,
    /** A segmented control's selected part. */
    val thumb: Color,
    /** The brand on a control: buttons and switches, with white on it. */
    val brand: Color,
    /** The brand as text or icon on [bg] and [card]. */
    val accent: Color,
    val ok: Color,
    val warn: Color,
    val danger: Color,
    /** The floating navigation's veil, over the blurred content. */
    val bar: Color,
    val rim: Color,
)

val LumeLight = LumeColors(
    dark = false,
    bg = Color(0xFFF1F4F9),
    card = Color(0xFFFFFFFF),
    fg = Color(0xFF111520),
    sub = Color(0xFF5F6878),
    line = Color(0x120F172A),
    fill = Color(0x0D0F172A),
    thumb = Color(0xFFFFFFFF),
    brand = Color(0xFF0A6FE8),
    accent = Color(0xFF0A6FE8),
    ok = Color(0xFF128A52),
    warn = Color(0xFF9A6200),
    danger = Color(0xFFC8313F),
    bar = Color(0xB8FFFFFF),
    rim = Color(0xFFFFFFFF),
)

val LumeDark = LumeColors(
    dark = true,
    bg = Color(0xFF000000),
    card = Color(0xFF15181F),
    fg = Color(0xFFF3F6FC),
    sub = Color(0xFF9AA4B6),
    line = Color(0x14FFFFFF),
    fill = Color(0x14FFFFFF),
    thumb = Color(0xFF3A4252),
    brand = Color(0xFF0A6FE8),
    accent = Color(0xFF5AA9FF),
    ok = Color(0xFF4ED496),
    warn = Color(0xFFE8B65A),
    danger = Color(0xFFF0707C),
    bar = Color(0x99232834),
    rim = Color(0x2EFFFFFF),
)

private val LocalLumeColors = staticCompositionLocalOf { LumeLight }

object Lume {
    val colors: LumeColors
        @Composable get() = LocalLumeColors.current
}

@OptIn(ExperimentalTextApi::class)
private fun inter(w: FontWeight) =
    Font(R.font.inter, w, variationSettings = FontVariation.Settings(FontVariation.weight(w.weight)))

/** Inter (OFL): the desktop's SF Pro may not ship in an APK. */
val Inter = FontFamily(
    inter(FontWeight.Normal), inter(FontWeight.Medium), inter(FontWeight.SemiBold), inter(FontWeight.Bold),
)

private val LumeTypography = Typography().run {
    // Material tracks small text out for Roboto; Inter is spaced as drawn.
    fun TextStyle.inter() = copy(fontFamily = Inter, letterSpacing = 0.sp)
    Typography(
        displayLarge.inter(), displayMedium.inter(), displaySmall.inter(),
        headlineLarge.inter(), headlineMedium.inter(), headlineSmall.inter(),
        titleLarge.inter(), titleMedium.inter(), titleSmall.inter(),
        bodyLarge.inter(), bodyMedium.inter(), bodySmall.inter(),
        labelLarge.inter(), labelMedium.inter(), labelSmall.inter(),
    )
}

@Composable
fun LumeTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    val c = if (dark) LumeDark else LumeLight
    val scheme = if (dark) {
        darkColorScheme(primary = c.accent, background = c.bg, surface = c.card, onSurface = c.fg, onBackground = c.fg)
    } else {
        lightColorScheme(primary = c.accent, background = c.bg, surface = c.card, onSurface = c.fg, onBackground = c.fg)
    }
    CompositionLocalProvider(LocalLumeColors provides c) {
        MaterialTheme(colorScheme = scheme, typography = LumeTypography, content = content)
    }
}
