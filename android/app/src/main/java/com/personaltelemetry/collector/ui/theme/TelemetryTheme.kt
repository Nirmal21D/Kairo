package com.personaltelemetry.collector.ui.theme

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

data class TelemetryPalette(
    val bg: Color,
    val surface: Color,
    val surfaceHigh: Color,
    val border: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val textMuted: Color,
    val ok: Color,
    val okBg: Color,
    val cyan: Color,
    val cyanBg: Color,
    val violet: Color,
    val violetBg: Color,
    val indigo: Color,
    val warn: Color,
    val warnBg: Color,
    val err: Color,
    val errBg: Color,
)

private val LightEspressoPalette = TelemetryPalette(
    bg = Color(0xFFFBF8F3),          // 60% Soft Oat Cream
    surface = Color(0xFFFFFFFF),     // Elevated white card
    surfaceHigh = Color(0xFFF3ECE1),
    border = Color(0xFFE7DEC8),
    textPrimary = Color(0xFF2B1E16), // 30% Deep Espresso Brown
    textSecondary = Color(0xFF6B5647),
    textMuted = Color(0xFF947E6E),
    ok = Color(0xFF15803D),          // Forest green (healthy)
    okBg = Color(0xFFDCFCE7),
    cyan = Color(0xFFEA580C),        // 10% Vibrant Tangerine
    cyanBg = Color(0xFFFFEDD5),
    violet = Color(0xFF574437),      // Warm Espresso Umber (neutral secondary)
    violetBg = Color(0xFFEFE7DC),
    indigo = Color(0xFFC2410C),      // Burnt Tangerine
    warn = Color(0xFFD97706),
    warnBg = Color(0xFFFEF3C7),
    err = Color(0xFFDC2626),
    errBg = Color(0xFFFEE2E2),
)

private val DarkEspressoPalette = TelemetryPalette(
    bg = Color(0xFF17120E),          // 60% Dark Espresso
    surface = Color(0xFF241C16),     // Elevated cocoa card
    surfaceHigh = Color(0xFF31261E),
    border = Color(0xFF3A2D23),
    textPrimary = Color(0xFFF7F2EB), // 30% Warm Linen
    textSecondary = Color(0xFFC7B9A8),
    textMuted = Color(0xFF8E7D6C),
    ok = Color(0xFF4ADE80),
    okBg = Color(0xFF052E16),
    cyan = Color(0xFFFB923C),        // 10% Soft Sunset Orange
    cyanBg = Color(0xFF431407),
    violet = Color(0xFFD6C7B6),      // Warm Taupe (neutral secondary)
    violetBg = Color(0xFF2D231B),
    indigo = Color(0xFFFDBA74),      // Soft Amber
    warn = Color(0xFFFBBF24),
    warnBg = Color(0xFF451A03),
    err = Color(0xFFF87171),
    errBg = Color(0xFF450A0A),
)

private val LocalTelemetryPalette = staticCompositionLocalOf { DarkEspressoPalette }

object TelemetryColors {
    val Bg: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.bg
    val Surface: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.surface
    val SurfaceHigh: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.surfaceHigh
    val Border: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.border
    val TextPrimary: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.textPrimary
    val TextSecondary: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.textSecondary
    val TextMuted: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.textMuted
    val Ok: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.ok
    val OkBg: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.okBg
    val Cyan: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.cyan
    val CyanBg: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.cyanBg
    val Violet: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.violet
    val VioletBg: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.violetBg
    val Indigo: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.indigo
    val Warn: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.warn
    val WarnBg: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.warnBg
    val Err: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.err
    val ErrBg: Color @Composable @ReadOnlyComposable get() = LocalTelemetryPalette.current.errBg
}

private val LightEspressoColorScheme = lightColorScheme(
    primary = LightEspressoPalette.cyan,
    onPrimary = Color.White,
    primaryContainer = LightEspressoPalette.cyanBg,
    onPrimaryContainer = LightEspressoPalette.cyan,
    secondary = LightEspressoPalette.violet,
    onSecondary = Color.White,
    secondaryContainer = LightEspressoPalette.violetBg,
    onSecondaryContainer = LightEspressoPalette.violet,
    tertiary = LightEspressoPalette.ok,
    onTertiary = Color.White,
    tertiaryContainer = LightEspressoPalette.okBg,
    onTertiaryContainer = LightEspressoPalette.ok,
    background = LightEspressoPalette.bg,
    onBackground = LightEspressoPalette.textPrimary,
    surface = LightEspressoPalette.surface,
    onSurface = LightEspressoPalette.textPrimary,
    surfaceVariant = LightEspressoPalette.surfaceHigh,
    onSurfaceVariant = LightEspressoPalette.textSecondary,
    outline = LightEspressoPalette.border,
    error = LightEspressoPalette.err,
    onError = Color.White,
    errorContainer = LightEspressoPalette.errBg,
    onErrorContainer = LightEspressoPalette.err,
)

private val DarkEspressoColorScheme = darkColorScheme(
    primary = DarkEspressoPalette.cyan,
    onPrimary = Color(0xFF17120E),
    primaryContainer = DarkEspressoPalette.cyanBg,
    onPrimaryContainer = DarkEspressoPalette.cyan,
    secondary = DarkEspressoPalette.violet,
    onSecondary = Color(0xFF17120E),
    secondaryContainer = DarkEspressoPalette.violetBg,
    onSecondaryContainer = DarkEspressoPalette.violet,
    tertiary = DarkEspressoPalette.ok,
    onTertiary = Color(0xFF052E16),
    tertiaryContainer = DarkEspressoPalette.okBg,
    onTertiaryContainer = DarkEspressoPalette.ok,
    background = DarkEspressoPalette.bg,
    onBackground = DarkEspressoPalette.textPrimary,
    surface = DarkEspressoPalette.surface,
    onSurface = DarkEspressoPalette.textPrimary,
    surfaceVariant = DarkEspressoPalette.surfaceHigh,
    onSurfaceVariant = DarkEspressoPalette.textSecondary,
    outline = DarkEspressoPalette.border,
    error = DarkEspressoPalette.err,
    onError = Color(0xFF450A0A),
    errorContainer = DarkEspressoPalette.errBg,
    onErrorContainer = DarkEspressoPalette.err,
)

@Composable
fun TelemetryTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    val palette = if (darkTheme) DarkEspressoPalette else LightEspressoPalette
    val scheme = if (darkTheme) DarkEspressoColorScheme else LightEspressoColorScheme
    CompositionLocalProvider(LocalTelemetryPalette provides palette) {
        MaterialTheme(
            colorScheme = scheme,
            content = content,
        )
    }
}

@Composable
fun SurfaceCard(
    modifier: Modifier = Modifier,
    containerColor: Color = Color.Unspecified,
    borderColor: Color = Color.Unspecified,
    content: @Composable ColumnScope.() -> Unit,
) {
    val resolvedBg = if (containerColor == Color.Unspecified) TelemetryColors.Surface else containerColor
    val resolvedBorder = if (borderColor == Color.Unspecified) TelemetryColors.Border else borderColor
    Card(
        modifier = modifier,
        shape = RoundedCornerShape(16.dp),
        colors = CardDefaults.cardColors(containerColor = resolvedBg),
        border = BorderStroke(1.dp, resolvedBorder),
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
            content = content,
        )
    }
}

@Composable
fun StatusPill(
    label: String,
    fg: Color,
    bg: Color,
    showDot: Boolean = false,
) {
    Surface(
        color = bg,
        shape = RoundedCornerShape(999.dp),
        border = BorderStroke(1.dp, fg.copy(alpha = 0.35f)),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 9.dp, vertical = 3.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            if (showDot) {
                Box(
                    modifier = Modifier
                        .size(6.dp)
                        .clip(CircleShape)
                        .background(fg),
                )
            }
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = fg,
            )
        }
    }
}

fun formatRelativeTime(nowMs: Long, tsMs: Long): String {
    if (tsMs <= 0L) return "Never"
    val diffSecs = ((nowMs - tsMs) / 1000L).coerceAtLeast(0L)
    return when {
        diffSecs < 60L -> "just now"
        diffSecs < 3600L -> "${diffSecs / 60L}m ago"
        diffSecs < 86_400L -> "${diffSecs / 3600L}h ago"
        else -> "${diffSecs / 86_400L}d ago"
    }
}

fun formatDurationHuman(ms: Long): String {
    if (ms <= 0L) return "0m"
    val totalMins = ms / 60_000L
    if (totalMins < 1L) return "${(ms / 1000L).coerceAtLeast(1L)}s"
    val hrs = totalMins / 60L
    val mins = totalMins % 60L
    return if (hrs > 0L) "${hrs}h ${mins}m" else "${mins}m"
}
