package com.personaltelemetry.collector.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.DirectionsWalk
import androidx.compose.material.icons.rounded.Notifications
import androidx.compose.material.icons.rounded.Pause
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Smartphone
import androidx.compose.material.icons.rounded.Sync
import androidx.compose.material.icons.rounded.WarningAmber
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.data.SettingsDiagnosticsSnapshot
import com.personaltelemetry.collector.health.BackgroundHealthReport
import com.personaltelemetry.collector.health.BatteryCollector
import com.personaltelemetry.collector.health.HealthConnectStatus
import com.personaltelemetry.collector.health.StepsCollectOutcome
import com.personaltelemetry.collector.health.StepsCollector
import com.personaltelemetry.collector.network.TailnetUrlValidator
import com.personaltelemetry.collector.sync.IngestSyncWorker
import com.personaltelemetry.collector.ui.theme.StatusPill
import com.personaltelemetry.collector.ui.theme.SurfaceCard
import com.personaltelemetry.collector.ui.theme.TelemetryColors
import com.personaltelemetry.collector.ui.theme.formatDurationHuman
import com.personaltelemetry.collector.ui.theme.formatRelativeTime
import com.personaltelemetry.collector.usage.CollectOutcome
import com.personaltelemetry.collector.usage.DailyPhoneInsights
import com.personaltelemetry.collector.usage.UsageCollector
import com.personaltelemetry.collector.usage.UsagePermissionHelper
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.time.LocalDate
import java.util.Locale

@Composable
fun HomeScreen(
    app: TelemetryApp,
    padding: PaddingValues,
    diagnostics: SettingsDiagnosticsSnapshot,
    dailyInsights: DailyPhoneInsights,
    isPaused: Boolean,
    pendingCount: Int,
    usageAccessGranted: Boolean,
    bgHealth: BackgroundHealthReport,
    hcStatus: HealthConnectStatus,
    privateAppsCount: Int,
    totalAppsCount: Int,
    uiBanner: String,
    onBanner: (String) -> Unit,
    onRefreshAll: () -> Unit,
    onOpenPrivacyTab: () -> Unit,
    onOpenSettingsTab: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val nowMs = System.currentTimeMillis()
    val todayKey = LocalDate.now().toString()

    val todaySteps = if (diagnostics.todayStatsDate == todayKey) diagnostics.todayStepsCount else 0L
    val cachedScreenMs = if (diagnostics.todayStatsDate == todayKey) diagnostics.todayScreenMs else 0L
    val todayScreenMs = maxOf(dailyInsights.totalScreenMs, cachedScreenMs)
    val cachedNotifs = if (diagnostics.todayStatsDate == todayKey) diagnostics.todayNotificationsCount else 0L
    val todayNotifs = maxOf(dailyInsights.notificationCount, cachedNotifs)
    val staleSyncHours = diagnostics.staleSyncAgeHours(nowMs)
    val urlValid = TailnetUrlValidator.validate(diagnostics.serverUrl).valid
    val doomStreakMins = dailyInsights.longestFeedStreakMs / 60_000L

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 16.dp, vertical = 16.dp)
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        if (diagnostics.authErrorWarning.isNotEmpty()) {
            ActionCard(
                title = "Token rejected by server",
                body = diagnostics.authErrorWarning,
                ctaLabel = "Update in Settings",
                accent = TelemetryColors.Err,
                accentBg = TelemetryColors.ErrBg,
                onClick = onOpenSettingsTab,
            )
        } else if (!diagnostics.configured || !urlValid) {
            ActionCard(
                title = "Connect your Tailscale Hub",
                body = "Set your hub URL and bearer token in Settings to begin syncing.",
                ctaLabel = "Open Settings",
                accent = TelemetryColors.AccentStrong,
                accentBg = TelemetryColors.AccentBg,
                onClick = onOpenSettingsTab,
            )
        } else if (!usageAccessGranted) {
            ActionCard(
                title = "Enable Usage Data Access",
                body = "Required to measure app time and screen standby cycles locally.",
                ctaLabel = "Grant Access",
                accent = TelemetryColors.AccentStrong,
                accentBg = TelemetryColors.AccentBg,
                onClick = { UsagePermissionHelper.openUsageAccessSettings(context) },
            )
        } else if (!diagnostics.hasCompletedAppReview) {
            ActionCard(
                title = "Confirm App Privacy Rules",
                body = "$privateAppsCount of $totalAppsCount installed apps are pre-protected as (private).",
                ctaLabel = "Review Apps",
                accent = TelemetryColors.AccentStrong,
                accentBg = TelemetryColors.SecondaryBg,
                onClick = onOpenPrivacyTab,
            )
        }

        if (staleSyncHours != null) {
            SurfaceCard(
                containerColor = TelemetryColors.WarnBg,
                borderColor = TelemetryColors.Warn.copy(alpha = 0.45f),
            ) {
                Text(
                    "Sync overdue (${staleSyncHours}h > 12h)",
                    style = MaterialTheme.typography.titleSmall,
                    color = TelemetryColors.Warn,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    "Connect Tailscale and tap Sync so Android UsageEvents stay fresh.",
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.TextSecondary,
                )
            }
        }

        // Hero Screen Time Ring Bento Card
        HeroScreenRingCard(
            todayScreenMs = todayScreenMs,
            todaySteps = todaySteps,
            doomStreakMins = doomStreakMins,
            isPaused = isPaused,
            nowMs = nowMs,
            lastSyncMs = diagnostics.lastSyncUtcMs,
        )

        // Oura-style Calm Daily Digest Narrative
        DailyNarrativeCard(
            diagnostics = diagnostics,
            todayScreenMs = todayScreenMs,
            todaySteps = todaySteps,
            doomStreakMins = doomStreakMins,
            doomApp = dailyInsights.longestFeedPackage,
            isPaused = isPaused,
            bgHealth = bgHealth,
            pendingCount = pendingCount,
            nowMs = nowMs,
            uiBanner = uiBanner,
        )

        // 2x2 Today KPI Grid
        Row(
            horizontalArrangement = Arrangement.spacedBy(16.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            StatTile(
                modifier = Modifier.weight(1f),
                eyebrow = "SCREEN ACTIVE",
                value = formatDurationHuman(todayScreenMs),
                sub = if (diagnostics.lastBatteryPct >= 0) {
                    val chg = if (diagnostics.lastBatteryCharging) " ⚡" else ""
                    "Battery ${diagnostics.lastBatteryPct}%$chg"
                } else {
                    "$privateAppsCount protected apps"
                },
                icon = Icons.Rounded.Smartphone,
                accent = TelemetryColors.Secondary,
            )
            StatTile(
                modifier = Modifier.weight(1f),
                eyebrow = "STEPS TODAY",
                value = String.format(Locale.US, "%,d", todaySteps),
                sub = if (diagnostics.lastStepsUtcMs > 0L) {
                    "Updated ${formatRelativeTime(nowMs, diagnostics.lastStepsUtcMs)}"
                } else {
                    "Tap Sync to read"
                },
                icon = Icons.AutoMirrored.Rounded.DirectionsWalk,
                accent = TelemetryColors.Accent,
            )
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(16.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            StatTile(
                modifier = Modifier.weight(1f),
                eyebrow = "NOTIFICATIONS",
                value = todayNotifs.toString(),
                sub = "Package interrupts today",
                icon = Icons.Rounded.Notifications,
                accent = TelemetryColors.AccentStrong,
            )
            StatTile(
                modifier = Modifier.weight(1f),
                eyebrow = "FEED PACE",
                value = if (doomStreakMins >= 20L) "${doomStreakMins}m" else "Calm",
                sub = if (doomStreakMins >= 20L) {
                    "Longest: ${dailyInsights.longestFeedPackage ?: "Feed"}"
                } else {
                    "Under 20m threshold"
                },
                icon = Icons.Rounded.WarningAmber,
                accent = if (doomStreakMins >= 20L) TelemetryColors.Warn else TelemetryColors.Ok,
            )
        }

        HourlyActivityCard(hourlyScreenMs = dailyInsights.hourlyScreenMs)

        // Offline Top Apps Card
        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Top Apps Today",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = TelemetryColors.TextPrimary,
                )
                StatusPill(
                    label = "On-device",
                    fg = TelemetryColors.TextSecondary,
                    bg = TelemetryColors.SurfaceHigh,
                )
            }

            if (dailyInsights.topApps.isEmpty()) {
                Text(
                    if (usageAccessGranted) "Tap Sync Now to sample today's app activity."
                    else "Grant Usage Access in Settings to view app summaries.",
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.TextMuted,
                )
            } else {
                val maxDur = dailyInsights.topApps.maxOf { it.durationMs }.coerceAtLeast(1L)
                Spacer(Modifier.height(2.dp))
                dailyInsights.topApps.forEach { entry ->
                    val frac = (entry.durationMs.toFloat() / maxDur.toFloat()).coerceIn(0.06f, 1f)
                    val isPrivate = entry.appLabel == "(private)"
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = entry.appLabel,
                                style = MaterialTheme.typography.bodyMedium,
                                color = if (isPrivate) TelemetryColors.TextSecondary else TelemetryColors.TextPrimary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                            Text(
                                text = formatDurationHuman(entry.durationMs),
                                style = MaterialTheme.typography.bodySmall.merge(
                                    TextStyle(fontFeatureSettings = "tnum"),
                                ),
                                color = TelemetryColors.TextSecondary,
                            )
                        }
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(6.dp)
                                .clip(RoundedCornerShape(999.dp))
                                .background(TelemetryColors.SurfaceHigh),
                        ) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth(frac)
                                    .height(6.dp)
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(if (isPrivate) TelemetryColors.TextMuted else TelemetryColors.Accent),
                            )
                        }
                    }
                }
            }
        }

        // Primary Sync & Pause Controls
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Button(
                modifier = Modifier
                    .weight(1.35f)
                    .height(48.dp),
                enabled = !isPaused,
                shape = RoundedCornerShape(14.dp),
                colors = ButtonDefaults.buttonColors(
                    containerColor = TelemetryColors.Accent,
                    contentColor = TelemetryColors.TextPrimary,
                ),
                onClick = {
                    scope.launch {
                        val out = withContext(Dispatchers.IO) {
                            UsageCollector.collectOnce(
                                context = context,
                                dao = app.queueDao,
                                settings = app.settings,
                                trigger = "manual",
                            )
                        }
                        val stepsOut = if (hcStatus.readStepsGranted) {
                            withContext(Dispatchers.IO) {
                                StepsCollector.collectOnce(
                                    context = context,
                                    dao = app.queueDao,
                                    settings = app.settings,
                                    inBackground = false,
                                )
                            }
                        } else {
                            null
                        }
                        withContext(Dispatchers.IO) {
                            BatteryCollector.collectIfChanged(context, app.queueDao, app.settings)
                        }
                        IngestSyncWorker.enqueueImmediate(
                            app,
                            trigger = "manual",
                            collectBeforeFlush = false,
                        )
                        val stepsPart = when (stepsOut) {
                            is StepsCollectOutcome.Collected ->
                                if (stepsOut.totalSteps > 0L) " · ${stepsOut.totalSteps} steps today" else ""
                            else -> ""
                        }
                        onBanner(
                            when (out) {
                                is CollectOutcome.Collected ->
                                    "Synced ${out.sessionsEmitted} sessions$stepsPart"
                                CollectOutcome.PermissionMissing ->
                                    "Grant Usage Access in Settings to collect sessions."
                                CollectOutcome.Paused ->
                                    "Collection is paused."
                                CollectOutcome.NoWindow ->
                                    "Sync triggered$stepsPart"
                            },
                        )
                        onRefreshAll()
                    }
                },
            ) {
                Icon(Icons.Rounded.Sync, contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(Modifier.size(8.dp))
                Text("Sync Now", fontWeight = FontWeight.SemiBold)
            }

            FilledTonalButton(
                modifier = Modifier
                    .weight(1f)
                    .height(48.dp),
                shape = RoundedCornerShape(14.dp),
                colors = ButtonDefaults.filledTonalButtonColors(
                    containerColor = if (isPaused) TelemetryColors.OkBg else TelemetryColors.SurfaceHigh,
                    contentColor = if (isPaused) TelemetryColors.Ok else TelemetryColors.TextPrimary,
                ),
                onClick = {
                    scope.launch {
                        val nextPaused = !isPaused
                        withContext(Dispatchers.IO) {
                            UsageCollector.setPaused(context, app.queueDao, app.settings, paused = nextPaused)
                        }
                        IngestSyncWorker.enqueueImmediate(
                            app,
                            trigger = "manual",
                            collectBeforeFlush = false,
                        )
                        onBanner(if (nextPaused) "Tracking paused" else "Tracking resumed")
                        onRefreshAll()
                    }
                },
            ) {
                Icon(
                    if (isPaused) Icons.Rounded.PlayArrow else Icons.Rounded.Pause,
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                )
                Spacer(Modifier.size(6.dp))
                Text(if (isPaused) "Resume" else "Pause")
            }
        }
    }
}

@Composable
private fun HeroScreenRingCard(
    todayScreenMs: Long,
    todaySteps: Long,
    doomStreakMins: Long,
    isPaused: Boolean,
    nowMs: Long,
    lastSyncMs: Long,
) {
    val syncLabel = when {
        isPaused -> "Paused"
        lastSyncMs > 0L -> "Synced ${formatRelativeTime(nowMs, lastSyncMs)}"
        else -> "Not synced yet"
    }
    val ringTrackColor = TelemetryColors.SurfaceHigh
    val ringAccentColor = TelemetryColors.Accent
    SurfaceCard(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "SCREEN TIME TODAY",
                style = MaterialTheme.typography.labelSmall,
                color = TelemetryColors.TextSecondary,
                fontWeight = FontWeight.SemiBold,
            )
            StatusPill(
                label = syncLabel,
                fg = if (isPaused) TelemetryColors.Warn else TelemetryColors.TextSecondary,
                bg = if (isPaused) TelemetryColors.WarnBg else TelemetryColors.SurfaceHigh,
                showDot = true,
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(192.dp),
            contentAlignment = Alignment.Center,
        ) {
            Canvas(Modifier.size(164.dp)) {
                val stroke = 12.dp.toPx()
                drawArc(
                    color = ringTrackColor,
                    startAngle = -90f,
                    sweepAngle = 360f,
                    useCenter = false,
                    style = Stroke(width = stroke, cap = StrokeCap.Round),
                )
                val dayProgress = (todayScreenMs.toFloat() / (24f * 60f * 60f * 1000f)).coerceIn(0f, 1f)
                if (dayProgress > 0f) {
                    drawArc(
                        color = ringAccentColor,
                        startAngle = -90f,
                        sweepAngle = 360f * dayProgress,
                        useCenter = false,
                        style = Stroke(width = stroke, cap = StrokeCap.Round),
                    )
                }
            }
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(
                    formatDurationHuman(todayScreenMs),
                    style = TextStyle(
                        fontSize = 30.sp,
                        fontWeight = FontWeight.Bold,
                        fontFeatureSettings = "tnum",
                        color = TelemetryColors.TextPrimary,
                    ),
                )
                Text("screen active", style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextMuted)
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            HeroMetric("Steps", String.format(Locale.US, "%,d", todaySteps))
            HeroMetric("Longest feed", if (doomStreakMins >= 20L) "${doomStreakMins}m" else "—")
        }
    }
}

@Composable
private fun HeroMetric(label: String, value: String) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(label, style = MaterialTheme.typography.labelSmall, color = TelemetryColors.TextMuted)
        Text(
            value,
            style = MaterialTheme.typography.titleSmall.merge(
                TextStyle(fontFeatureSettings = "tnum"),
            ),
            color = TelemetryColors.TextPrimary,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

@Composable
private fun HourlyActivityCard(hourlyScreenMs: List<Long>) {
    val maxMs = hourlyScreenMs.maxOrNull()?.coerceAtLeast(1L) ?: 1L
    val activeBarColor = TelemetryColors.Accent
    val emptyBarColor = TelemetryColors.SurfaceHigh
    SurfaceCard(modifier = Modifier.fillMaxWidth()) {
        Text(
            "HOURLY ACTIVITY",
            style = MaterialTheme.typography.labelSmall,
            color = TelemetryColors.TextSecondary,
            fontWeight = FontWeight.SemiBold,
        )
        Canvas(
            modifier = Modifier
                .fillMaxWidth()
                .height(76.dp)
                .semantics {
                    contentDescription = "Screen activity by hour: " + hourlyScreenMs
                        .take(24)
                        .mapIndexed { hour, duration -> "$hour:00 ${formatDurationHuman(duration)}" }
                        .joinToString(", ")
                },
        ) {
            val count = 24
            val gap = 3.dp.toPx()
            val barWidth = ((size.width - gap * (count - 1)) / count).coerceAtLeast(1f)
            val baseline = size.height
            hourlyScreenMs.take(count).forEachIndexed { index, durationMs ->
                val fraction = (durationMs.toFloat() / maxMs.toFloat()).coerceIn(0f, 1f)
                val barHeight = (baseline * fraction).coerceAtLeast(if (durationMs > 0L) 3.dp.toPx() else 2.dp.toPx())
                drawRoundRect(
                    color = if (durationMs > 0L) activeBarColor else emptyBarColor,
                    topLeft = androidx.compose.ui.geometry.Offset(
                        x = index * (barWidth + gap),
                        y = baseline - barHeight,
                    ),
                    size = androidx.compose.ui.geometry.Size(barWidth, barHeight),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(2.dp.toPx()),
                )
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            listOf("00", "06", "12", "18", "23").forEach { hour ->
                Text(hour, style = MaterialTheme.typography.labelSmall, color = TelemetryColors.TextMuted)
            }
        }
    }
}

@Composable
private fun DailyNarrativeCard(
    diagnostics: SettingsDiagnosticsSnapshot,
    todayScreenMs: Long,
    todaySteps: Long,
    doomStreakMins: Long,
    doomApp: String?,
    isPaused: Boolean,
    bgHealth: BackgroundHealthReport,
    pendingCount: Int,
    nowMs: Long,
    uiBanner: String,
) {
    val narrative = when {
        uiBanner.isNotEmpty() -> uiBanner
        isPaused -> "Collection is paused cleanly. Tap Resume whenever you want to track again."
        doomStreakMins >= 20L ->
            "You've used the phone ${formatDurationHuman(todayScreenMs)} with $todaySteps steps today — ${doomApp ?: "a feed app"} hit a ${doomStreakMins}m stretch."
        todayScreenMs > 0L || todaySteps > 0L ->
            "You've logged ${formatDurationHuman(todayScreenMs)} screen time and $todaySteps steps today — steady, calm pace."
        else ->
            "Quiet day so far. Background sync keeps your timeline and steps updated over Tailscale."
    }

    val syncNote = when {
        isPaused -> "Paused"
        !bgHealth.tailscaleVpnActive -> if (pendingCount > 0) "Offline · $pendingCount queued" else "Offline queue ready"
        diagnostics.lastSyncUtcMs > 0L -> "Synced ${formatRelativeTime(nowMs, diagnostics.lastSyncUtcMs)}"
        else -> "Ready to sync"
    }

    SurfaceCard(
        containerColor = TelemetryColors.Surface,
        borderColor = TelemetryColors.Ok.copy(alpha = 0.25f),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "DAILY COMPANION",
                style = MaterialTheme.typography.labelSmall,
                color = TelemetryColors.Ok,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                syncNote,
                style = MaterialTheme.typography.labelSmall,
                color = TelemetryColors.TextMuted,
            )
        }
        Text(
            text = narrative,
            style = MaterialTheme.typography.bodyLarge,
            color = TelemetryColors.TextPrimary,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun StatTile(
    modifier: Modifier,
    eyebrow: String,
    value: String,
    sub: String,
    icon: ImageVector,
    accent: Color,
) {
    SurfaceCard(modifier = modifier) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = eyebrow,
                style = MaterialTheme.typography.labelSmall,
                color = TelemetryColors.TextSecondary,
                fontWeight = FontWeight.SemiBold,
            )
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = accent,
                modifier = Modifier.size(17.dp),
            )
        }
        Text(
            text = value,
            style = TextStyle(
                fontSize = 26.sp,
                fontWeight = FontWeight.Bold,
                fontFeatureSettings = "tnum",
                color = TelemetryColors.TextPrimary,
            ),
        )
        Text(
            text = sub,
            style = MaterialTheme.typography.bodySmall,
            color = TelemetryColors.TextMuted,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun ActionCard(
    title: String,
    body: String,
    ctaLabel: String,
    accent: Color,
    accentBg: Color,
    onClick: () -> Unit,
) {
    val readableAccent = if (accent == TelemetryColors.Accent) TelemetryColors.AccentStrong else accent
    SurfaceCard(
        containerColor = accentBg,
        borderColor = accent.copy(alpha = 0.4f),
    ) {
        Text(title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold, color = readableAccent)
        Text(body, style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextPrimary)
        OutlinedButton(
            onClick = onClick,
            shape = RoundedCornerShape(10.dp),
        ) {
            Text(ctaLabel, color = readableAccent, fontWeight = FontWeight.SemiBold)
        }
    }
}
