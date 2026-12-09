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

private val LightSlatePalette = TelemetryPalette(
    bg = Color(0xFFF1F5F9),          // 60% Cool Mist Slate
    surface = Color(0xFFFFFFFF),     // Elevated white card
    surfaceHigh = Color(0xFFE2E8F0),
    border = Color(0xFFCBD5E1),
    textPrimary = Color(0xFF1E293B), // 30% Deep Navy-Slate
    textSecondary = Color(0xFF475569),
    textMuted = Color(0xFF64748B),
    ok = Color(0xFF059669),
    okBg = Color(0xFFD1FAE5),
    cyan = Color(0xFF2563EB),        // 10% Electric Blue accent
    cyanBg = Color(0xFFDBEAFE),
    violet = Color(0xFF334155),      // Clean slate (no purple)
    violetBg = Color(0xFFE2E8F0),
    indigo = Color(0xFF1D4ED8),
    warn = Color(0xFFD97706),
    warnBg = Color(0xFFFEF3C7),
    err = Color(0xFFDC2626),
    errBg = Color(0xFFFEE2E2),
)

private val DarkSlatePalette = TelemetryPalette(
    bg = Color(0xFF0F172A),          // 60% Midnight Navy
    surface = Color(0xFF1E293B),     // Elevated navy card
    surfaceHigh = Color(0xFF334155),
    border = Color(0xFF334155),
    textPrimary = Color(0xFFF8FAFC), // 30% Soft Ice
    textSecondary = Color(0xFFCBD5E1),
    textMuted = Color(0xFF94A3B8),
    ok = Color(0xFF34D399),
    okBg = Color(0xFF064E3B),
    cyan = Color(0xFF3B82F6),        // 10% Electric Blue (dark mode)
    cyanBg = Color(0xFF1E3A8A),
    violet = Color(0xFF94A3B8),      // Clean slate (no purple)
    violetBg = Color(0xFF334155),
    indigo = Color(0xFF60A5FA),
    warn = Color(0xFFFBBF24),
    warnBg = Color(0xFF451A03),
    err = Color(0xFFF87171),
    errBg = Color(0xFF450A0A),
)

private val LocalTelemetryPalette = staticCompositionLocalOf { DarkSlatePalette }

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

private val LightSlateColorScheme = lightColorScheme(
    primary = LightSlatePalette.cyan,
    onPrimary = Color.White,
    primaryContainer = LightSlatePalette.cyanBg,
    onPrimaryContainer = LightSlatePalette.cyan,
    secondary = LightSlatePalette.violet,
    onSecondary = Color.White,
    secondaryContainer = LightSlatePalette.violetBg,
    onSecondaryContainer = LightSlatePalette.violet,
    tertiary = LightSlatePalette.ok,
    onTertiary = Color.White,
    tertiaryContainer = LightSlatePalette.okBg,
    onTertiaryContainer = LightSlatePalette.ok,
    background = LightSlatePalette.bg,
    onBackground = LightSlatePalette.textPrimary,
    surface = LightSlatePalette.surface,
    onSurface = LightSlatePalette.textPrimary,
    surfaceVariant = LightSlatePalette.surfaceHigh,
    onSurfaceVariant = LightSlatePalette.textSecondary,
    outline = LightSlatePalette.border,
    error = LightSlatePalette.err,
    onError = Color.White,
    errorContainer = LightSlatePalette.errBg,
    onErrorContainer = LightSlatePalette.err,
)

private val DarkSlateColorScheme = darkColorScheme(
    primary = DarkSlatePalette.cyan,
    onPrimary = Color(0xFF0F172A),
    primaryContainer = DarkSlatePalette.cyanBg,
    onPrimaryContainer = DarkSlatePalette.cyan,
    secondary = DarkSlatePalette.violet,
    onSecondary = Color(0xFF0F172A),
    secondaryContainer = DarkSlatePalette.violetBg,
    onSecondaryContainer = DarkSlatePalette.violet,
    tertiary = DarkSlatePalette.ok,
    onTertiary = Color(0xFF052E16),
    tertiaryContainer = DarkSlatePalette.okBg,
    onTertiaryContainer = DarkSlatePalette.ok,
    background = DarkSlatePalette.bg,
    onBackground = DarkSlatePalette.textPrimary,
    surface = DarkSlatePalette.surface,
    onSurface = DarkSlatePalette.textPrimary,
    surfaceVariant = DarkSlatePalette.surfaceHigh,
    onSurfaceVariant = DarkSlatePalette.textSecondary,
    outline = DarkSlatePalette.border,
    error = DarkSlatePalette.err,
    onError = Color(0xFF450A0A),
    errorContainer = DarkSlatePalette.errBg,
    onErrorContainer = DarkSlatePalette.err,
)

@Composable
fun TelemetryTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    val palette = if (darkTheme) DarkSlatePalette else LightSlatePalette
    val scheme = if (darkTheme) DarkSlateColorScheme else LightSlateColorScheme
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
