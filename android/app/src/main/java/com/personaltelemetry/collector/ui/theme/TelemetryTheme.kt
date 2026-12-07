package com.personaltelemetry.collector.ui.theme

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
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
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

object TelemetryColors {
    val Bg = Color(0xFF0B0E13)
    val Surface = Color(0xFF121721)
    val SurfaceHigh = Color(0xFF171E2B)
    val Border = Color(0xFF1F2838)
    val TextPrimary = Color(0xFFEEF1F6)
    val TextSecondary = Color(0xFF8F9BB0)
    val TextMuted = Color(0xFF5F6C82)

    // Calm Oura-inspired semantic palette matching the web hub
    val Ok = Color(0xFF5EEAD4)        // sage-teal (Focus / Healthy)
    val OkBg = Color(0xFF0F2625)
    val Cyan = Color(0xFF7DD3FC)      // soft sky (Steps / Sync)
    val CyanBg = Color(0xFF112433)
    val Violet = Color(0xFFB794F4)    // soft lavender (Phone screen / notifications)
    val VioletBg = Color(0xFF211B33)
    val Indigo = Color(0xFF818CF8)    // rest / sleep
    val Warn = Color(0xFFF6AD55)      // warm amber (Doomscroll / notice)
    val WarnBg = Color(0xFF2A2012)
    val Err = Color(0xFFF87171)       // coral (Alert)
    val ErrBg = Color(0xFF2E161A)
}

private val ObsidianColorScheme = darkColorScheme(
    primary = TelemetryColors.Cyan,
    onPrimary = Color(0xFF051524),
    primaryContainer = TelemetryColors.CyanBg,
    onPrimaryContainer = TelemetryColors.Cyan,
    secondary = TelemetryColors.Violet,
    onSecondary = Color(0xFF160F2E),
    secondaryContainer = TelemetryColors.VioletBg,
    onSecondaryContainer = TelemetryColors.Violet,
    tertiary = TelemetryColors.Ok,
    onTertiary = Color(0xFF042117),
    tertiaryContainer = TelemetryColors.OkBg,
    onTertiaryContainer = TelemetryColors.Ok,
    background = TelemetryColors.Bg,
    onBackground = TelemetryColors.TextPrimary,
    surface = TelemetryColors.Surface,
    onSurface = TelemetryColors.TextPrimary,
    surfaceVariant = TelemetryColors.SurfaceHigh,
    onSurfaceVariant = TelemetryColors.TextSecondary,
    outline = TelemetryColors.Border,
    error = TelemetryColors.Err,
    onError = Color(0xFF2B0B10),
    errorContainer = TelemetryColors.ErrBg,
    onErrorContainer = TelemetryColors.Err,
)

@Composable
fun TelemetryTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = ObsidianColorScheme,
        content = content,
    )
}

@Composable
fun SurfaceCard(
    modifier: Modifier = Modifier,
    containerColor: Color = TelemetryColors.Surface,
    borderColor: Color = TelemetryColors.Border,
    content: @Composable ColumnScope.() -> Unit,
) {
    Card(
        modifier = modifier,
        shape = RoundedCornerShape(16.dp),
        colors = CardDefaults.cardColors(containerColor = containerColor),
        border = BorderStroke(1.dp, borderColor),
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
