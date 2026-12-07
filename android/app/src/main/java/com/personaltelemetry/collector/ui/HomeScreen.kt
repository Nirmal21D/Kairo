package com.personaltelemetry.collector.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.material.icons.rounded.BatteryChargingFull
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.ExpandLess
import androidx.compose.material.icons.rounded.ExpandMore
import androidx.compose.material.icons.rounded.Pause
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Shield
import androidx.compose.material.icons.rounded.Smartphone
import androidx.compose.material.icons.rounded.Sync
import androidx.compose.material.icons.rounded.VpnKey
import androidx.compose.material.icons.rounded.WarningAmber
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.QuarantinedEventEntity
import com.personaltelemetry.collector.data.SettingsDiagnosticsSnapshot
import com.personaltelemetry.collector.data.UlidGenerator
import com.personaltelemetry.collector.health.BackgroundHealthReport
import com.personaltelemetry.collector.health.BatteryCollector
import com.personaltelemetry.collector.health.HealthConnectStatus
import com.personaltelemetry.collector.health.OneUiSettingsIntents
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
import com.personaltelemetry.collector.usage.UsageCollector
import com.personaltelemetry.collector.usage.UsagePermissionHelper
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.time.LocalDate
import java.util.Date
import java.util.Locale
import java.util.TimeZone

@Composable
fun HomeScreen(
    app: TelemetryApp,
    padding: PaddingValues,
    diagnostics: SettingsDiagnosticsSnapshot,
    stateEpoch: String,
    nextSeq: Long,
    isPaused: Boolean,
    pendingCount: Int,
    quarantinedCount: Int,
    recentQuarantined: List<QuarantinedEventEntity>,
    usageAccessGranted: Boolean,
    bgHealth: BackgroundHealthReport,
    hcStatus: HealthConnectStatus,
    collectWorkState: String,
    syncWorkState: String,
    privateAppsCount: Int,
    totalAppsCount: Int,
    uiBanner: String,
    onBanner: (String) -> Unit,
    onRefreshSystemChecks: () -> Unit,
    onRequestHealthPermissions: () -> Unit,
    onOpenPrivacyTab: () -> Unit,
    onOpenSettingsTab: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val nowMs = System.currentTimeMillis()
    val todayKey = LocalDate.now().toString()
    var diagnosticsExpanded by remember { mutableStateOf(false) }

    val todaySteps = if (diagnostics.todayStatsDate == todayKey) diagnostics.todayStepsCount else 0L
    val todayScreenMs = if (diagnostics.todayStatsDate == todayKey) diagnostics.todayScreenMs else 0L
    val todayNotifs = if (diagnostics.todayStatsDate == todayKey) diagnostics.todayNotificationsCount else 0L
    val staleSyncHours = diagnostics.staleSyncAgeHours(nowMs)
    val retentionHours = diagnostics.observedRetentionHours(nowMs)
    val urlValid = TailnetUrlValidator.validate(diagnostics.serverUrl).valid

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 16.dp, vertical = 12.dp)
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        HeroStatusCard(
            diagnostics = diagnostics,
            isPaused = isPaused,
            bgHealth = bgHealth,
            usageAccessGranted = usageAccessGranted,
            urlValid = urlValid,
            pendingCount = pendingCount,
            nowMs = nowMs,
            uiBanner = uiBanner,
        )

        if (diagnostics.authErrorWarning.isNotEmpty()) {
            SurfaceCard(
                containerColor = TelemetryColors.ErrBg,
                borderColor = TelemetryColors.Err.copy(alpha = 0.5f),
            ) {
                Text(
                    "Token rejected by server",
                    style = MaterialTheme.typography.titleSmall,
                    color = TelemetryColors.Err,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    diagnostics.authErrorWarning,
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.TextPrimary,
                )
                OutlinedButton(onClick = onOpenSettingsTab) {
                    Text("Update Token in Settings")
                }
            }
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
                    "Connect Tailscale and sync soon so UsageStats events aren't aged out.",
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }

        // Onboarding nudges shown only when action is still pending.
        if (!diagnostics.configured || !urlValid) {
            ActionPromptCard(
                title = "Connect your Tailscale Hub",
                body = "Add your hub's Tailscale URL and device token to start syncing.",
                ctaLabel = "Open Settings",
                accent = TelemetryColors.Cyan,
                accentBg = TelemetryColors.CyanBg,
                onClick = onOpenSettingsTab,
            )
        } else if (!usageAccessGranted) {
            ActionPromptCard(
                title = "Enable Usage Data Access",
                body = "Allows tracking app durations (package names only) and screen on/off states.",
                ctaLabel = "Grant Usage Access",
                accent = TelemetryColors.Cyan,
                accentBg = TelemetryColors.CyanBg,
                onClick = { UsagePermissionHelper.openUsageAccessSettings(context) },
            )
        } else if (!diagnostics.hasCompletedAppReview) {
            ActionPromptCard(
                title = "Confirm App Privacy Rules",
                body = "$privateAppsCount of $totalAppsCount installed apps are pre-protected as (private). Review once to clear this prompt.",
                ctaLabel = "Review Apps",
                accent = TelemetryColors.Violet,
                accentBg = TelemetryColors.VioletBg,
                onClick = onOpenPrivacyTab,
            )
        }

        // Today KPI summary grid
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            SurfaceCard(modifier = Modifier.weight(1f)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        "STEPS TODAY",
                        style = MaterialTheme.typography.labelSmall,
                        color = TelemetryColors.TextSecondary,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Icon(
                        Icons.AutoMirrored.Rounded.DirectionsWalk,
                        contentDescription = null,
                        tint = TelemetryColors.Cyan,
                        modifier = Modifier.size(18.dp),
                    )
                }
                Text(
                    text = String.format(Locale.US, "%,d", todaySteps),
                    style = TextStyle(
                        fontSize = 28.sp,
                        fontWeight = FontWeight.Bold,
                        fontFeatureSettings = "tnum",
                        color = TelemetryColors.TextPrimary,
                    ),
                )
                Text(
                    text = if (diagnostics.lastStepsUtcMs > 0L) {
                        "Updated ${formatRelativeTime(nowMs, diagnostics.lastStepsUtcMs)}"
                    } else {
                        "Tap Sync to read"
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.TextSecondary,
                )
            }

            SurfaceCard(modifier = Modifier.weight(1f)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        "SCREEN ACTIVE",
                        style = MaterialTheme.typography.labelSmall,
                        color = TelemetryColors.TextSecondary,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Icon(
                        Icons.Rounded.Smartphone,
                        contentDescription = null,
                        tint = TelemetryColors.Violet,
                        modifier = Modifier.size(18.dp),
                    )
                }
                Text(
                    text = formatDurationHuman(todayScreenMs),
                    style = TextStyle(
                        fontSize = 28.sp,
                        fontWeight = FontWeight.Bold,
                        fontFeatureSettings = "tnum",
                        color = TelemetryColors.TextPrimary,
                    ),
                )
                val batCaption = if (diagnostics.lastBatteryPct >= 0) {
                    val chg = if (diagnostics.lastBatteryCharging) " ⚡" else ""
                    " · ${diagnostics.lastBatteryPct}%$chg"
                } else {
                    ""
                }
                Text(
                    text = "$todayNotifs pings · $privateAppsCount private$batCaption",
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.TextSecondary,
                )
            }
        }

        // Primary controls
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Button(
                modifier = Modifier.weight(1.35f).height(48.dp),
                enabled = !isPaused,
                shape = RoundedCornerShape(12.dp),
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
                                if (stepsOut.totalSteps > 0L) " · +${stepsOut.totalSteps} steps" else ""
                            else -> ""
                        }
                        onBanner(
                            when (out) {
                                is CollectOutcome.Collected ->
                                    "Synced ${out.sessionsEmitted} sessions$stepsPart"
                                CollectOutcome.PermissionMissing ->
                                    "Grant Usage Access to collect app sessions."
                                CollectOutcome.Paused ->
                                    "Collection is paused."
                                CollectOutcome.NoWindow ->
                                    "Sync triggered$stepsPart"
                            },
                        )
                        onRefreshSystemChecks()
                    }
                },
            ) {
                Icon(Icons.Rounded.Sync, contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(Modifier.size(8.dp))
                Text("Sync Now", fontWeight = FontWeight.SemiBold)
            }

            FilledTonalButton(
                modifier = Modifier.weight(1f).height(48.dp),
                shape = RoundedCornerShape(12.dp),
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
                        onRefreshSystemChecks()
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

        // System Health & Protection Checks
        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Protection & Background Health",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                )
                val allOk = diagnostics.configured && urlValid && usageAccessGranted &&
                    bgHealth.overallOk && hcStatus.readStepsGranted &&
                    (!hcStatus.backgroundReadSupported || hcStatus.backgroundReadGranted)
                StatusPill(
                    label = if (allOk) "Healthy" else "Needs Setup",
                    fg = if (allOk) TelemetryColors.Ok else TelemetryColors.Warn,
                    bg = if (allOk) TelemetryColors.OkBg else TelemetryColors.WarnBg,
                )
            }

            Spacer(Modifier.height(2.dp))

            ChecklistRow(
                icon = Icons.Rounded.VpnKey,
                title = "Tailscale Hub",
                pillLabel = when {
                    !diagnostics.configured || !urlValid -> "Setup"
                    bgHealth.tailscaleVpnActive -> "Connected"
                    else -> "VPN off"
                },
                ok = diagnostics.configured && urlValid && bgHealth.tailscaleVpnActive,
                warnInsteadOfError = diagnostics.configured && urlValid && !bgHealth.tailscaleVpnActive,
            )

            HorizontalDivider(color = TelemetryColors.Border.copy(alpha = 0.6f))

            ChecklistRow(
                icon = Icons.Rounded.Smartphone,
                title = "Usage Data Access",
                pillLabel = if (usageAccessGranted) "Active" else "Enable",
                ok = usageAccessGranted,
            )

            HorizontalDivider(color = TelemetryColors.Border.copy(alpha = 0.6f))

            ChecklistRow(
                icon = Icons.Rounded.Shield,
                title = "App Privacy Review",
                pillLabel = if (diagnostics.hasCompletedAppReview) "$privateAppsCount private" else "Review",
                ok = diagnostics.hasCompletedAppReview,
            )

            HorizontalDivider(color = TelemetryColors.Border.copy(alpha = 0.6f))

            ChecklistRow(
                icon = Icons.Rounded.BatteryChargingFull,
                title = "One UI Battery (${bgHealth.standbyBucketLabel})",
                pillLabel = if (bgHealth.overallOk) "Unrestricted" else "Action needed",
                ok = bgHealth.overallOk,
            )

            HorizontalDivider(color = TelemetryColors.Border.copy(alpha = 0.6f))

            ChecklistRow(
                icon = Icons.AutoMirrored.Rounded.DirectionsWalk,
                title = "Health Connect Steps",
                pillLabel = when {
                    hcStatus.readStepsGranted && (!hcStatus.backgroundReadSupported || hcStatus.backgroundReadGranted) -> "Steps + BG"
                    hcStatus.readStepsGranted -> "FG only"
                    else -> "Grant"
                },
                ok = hcStatus.readStepsGranted && (!hcStatus.backgroundReadSupported || hcStatus.backgroundReadGranted),
                warnInsteadOfError = hcStatus.readStepsGranted,
            )

            if (!bgHealth.batteryUnrestricted || !bgHealth.tailscaleVpnActive || !hcStatus.readStepsGranted ||
                (hcStatus.backgroundReadSupported && !hcStatus.backgroundReadGranted) || bgHealth.dataSaverBlocking
            ) {
                Spacer(Modifier.height(4.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    if (!bgHealth.batteryUnrestricted) {
                        Button(
                            modifier = Modifier.weight(1f),
                            onClick = { OneUiSettingsIntents.requestUnrestrictedBattery(context) },
                        ) {
                            Text("Set Unrestricted")
                        }
                    }
                    if (!hcStatus.readStepsGranted || (hcStatus.backgroundReadSupported && !hcStatus.backgroundReadGranted)) {
                        Button(
                            modifier = Modifier.weight(1f),
                            onClick = {
                                if (hcStatus.available) {
                                    onRequestHealthPermissions()
                                } else {
                                    StepsCollector.openHealthConnectUpdateOrSettings(context)
                                }
                            },
                        ) {
                            Text(if (hcStatus.readStepsGranted) "Grant BG Steps" else "Grant Steps")
                        }
                    }
                    if (!bgHealth.tailscaleVpnActive) {
                        OutlinedButton(
                            modifier = Modifier.weight(1f),
                            onClick = {
                                if (!OneUiSettingsIntents.openTailscaleApp(context)) {
                                    onBanner("Tailscale app not installed.")
                                }
                            },
                        ) {
                            Text("Open Tailscale")
                        }
                    }
                }
            }

            if (bgHealth.batteryUnrestricted) {
                Text(
                    "Note: One UI hides Unrestricted apps from 'Never auto sleeping apps' — that's expected.",
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.TextMuted,
                )
            } else {
                bgHealth.warnings.forEach { warn ->
                    Text(
                        "• $warn",
                        style = MaterialTheme.typography.bodySmall,
                        color = TelemetryColors.Warn,
                    )
                }
            }
        }

        // Collapsible Technical Diagnostics drawer (clean by default for showcase)
        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { diagnosticsExpanded = !diagnosticsExpanded },
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Technical Diagnostics",
                    style = MaterialTheme.typography.titleSmall,
                    color = TelemetryColors.TextSecondary,
                    fontWeight = FontWeight.SemiBold,
                )
                Icon(
                    if (diagnosticsExpanded) Icons.Rounded.ExpandLess else Icons.Rounded.ExpandMore,
                    contentDescription = if (diagnosticsExpanded) "Collapse" else "Expand",
                    tint = TelemetryColors.TextSecondary,
                )
            }

            AnimatedVisibility(visible = diagnosticsExpanded) {
                Column(
                    modifier = Modifier.padding(top = 8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text("Server: ${diagnostics.serverUrl.ifEmpty { "(not set)" }}", style = MaterialTheme.typography.bodySmall)
                    Text("State: ${if (isPaused) "PAUSED" else "ACTIVE"} | Epoch: $stateEpoch", style = MaterialTheme.typography.bodySmall)
                    Text("Next seq: $nextSeq | Pending: $pendingCount | Quarantined: $quarantinedCount", style = MaterialTheme.typography.bodySmall)
                    Text("Last collect (${formatTimestamp(diagnostics.lastCollectUtcMs)}): ${diagnostics.lastCollectStatus}", style = MaterialTheme.typography.bodySmall)
                    Text("Last sync (${formatTimestamp(diagnostics.lastSyncUtcMs)}): ${diagnostics.lastSyncStatus}", style = MaterialTheme.typography.bodySmall)
                    Text("Last steps (${formatTimestamp(diagnostics.lastStepsUtcMs)}): ${diagnostics.lastStepsStatus}", style = MaterialTheme.typography.bodySmall)
                    val retLabel = retentionHours?.let {
                        String.format(Locale.US, "%.1f hours observed on A33 UsageEvents buffer", it)
                    } ?: "Sampling UsageEvents retention..."
                    Text("Device retention: $retLabel", style = MaterialTheme.typography.bodySmall)
                    Text("Workers: Collect=$collectWorkState | Sync=$syncWorkState", style = MaterialTheme.typography.bodySmall)
                    Text("Health Connect tip: enable Samsung Health -> Settings -> Health Connect -> Steps.", style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextMuted)

                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(top = 4.dp)) {
                        OutlinedButton(
                            modifier = Modifier.weight(1f),
                            onClick = { OneUiSettingsIntents.openAppInfoSettings(context) },
                        ) {
                            Text("App Info")
                        }
                        OutlinedButton(
                            modifier = Modifier.weight(1f),
                            onClick = { StepsCollector.openHealthConnectUpdateOrSettings(context) },
                        ) {
                            Text("Health Connect")
                        }
                    }

                    OutlinedButton(
                        modifier = Modifier.fillMaxWidth(),
                        onClick = {
                            scope.launch {
                                val now = System.currentTimeMillis()
                                val tzSecs = TimeZone.getDefault().getOffset(now) / 1000
                                val sessionId = UlidGenerator.newUlid(now)
                                val inserted = app.queueDao.enqueueEvents(
                                    listOf(
                                        EventDraft(
                                            source = "phone",
                                            kind = "screen_session",
                                            startUtcMs = now - 5_000,
                                            endUtcMs = now,
                                            tzOffsetSecs = tzSecs,
                                            value = 5.0,
                                            metadataJson = """{"package":"com.personaltelemetry.collector.test","category":"test","session_id":"$sessionId","closed_reason":"flush","duration_ms":5000}""",
                                        ),
                                    ),
                                    nowMs = now,
                                )
                                IngestSyncWorker.enqueueImmediate(
                                    app,
                                    trigger = "manual",
                                    collectBeforeFlush = false,
                                )
                                onBanner("Queued test event seq=${inserted.first().seq}")
                            }
                        },
                    ) {
                        Text("Send Diagnostic Test Event")
                    }

                    if (recentQuarantined.isNotEmpty()) {
                        HorizontalDivider(color = TelemetryColors.Border)
                        Text("Recent Quarantined (HTTP 400)", style = MaterialTheme.typography.labelMedium, color = TelemetryColors.Err)
                        recentQuarantined.take(5).forEach { q ->
                            Text("seq=${q.seq}: ${q.reason}", style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextSecondary)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HeroStatusCard(
    diagnostics: SettingsDiagnosticsSnapshot,
    isPaused: Boolean,
    bgHealth: BackgroundHealthReport,
    usageAccessGranted: Boolean,
    urlValid: Boolean,
    pendingCount: Int,
    nowMs: Long,
    uiBanner: String,
) {
    val (headline, sub, fg, bg) = when {
        isPaused -> Quad("Collection Paused", "Tap Resume when ready to record again.", TelemetryColors.Warn, TelemetryColors.WarnBg)
        !diagnostics.configured || !urlValid -> Quad("Setup Incomplete", "Configure your Tailscale hub URL and bearer token.", TelemetryColors.Cyan, TelemetryColors.CyanBg)
        !usageAccessGranted -> Quad("Permission Needed", "Grant Usage Access to begin recording sessions.", TelemetryColors.Cyan, TelemetryColors.CyanBg)
        !bgHealth.tailscaleVpnActive -> Quad(
            "Tailscale Disconnected",
            if (pendingCount > 0) "$pendingCount event(s) safely queued offline." else "Collecting locally until VPN reconnects.",
            TelemetryColors.Warn,
            TelemetryColors.WarnBg,
        )
        else -> {
            val syncAge = if (diagnostics.lastSyncUtcMs > 0L) {
                "Last synced ${formatRelativeTime(nowMs, diagnostics.lastSyncUtcMs)}"
            } else {
                "Ready to sync"
            }
            val qNote = if (pendingCount > 0) " · $pendingCount queued" else " · Queue clear"
            Quad("All Systems Active", "$syncAge$qNote", TelemetryColors.Ok, TelemetryColors.OkBg)
        }
    }

    SurfaceCard(
        containerColor = bg,
        borderColor = fg.copy(alpha = 0.35f),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    if (fg == TelemetryColors.Ok) Icons.Rounded.CheckCircle else Icons.Rounded.WarningAmber,
                    contentDescription = null,
                    tint = fg,
                    modifier = Modifier.size(20.dp),
                )
                Text(
                    headline,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                    color = TelemetryColors.TextPrimary,
                )
            }
            StatusPill(
                label = if (isPaused) "Paused" else if (bgHealth.tailscaleVpnActive) "Tailnet" else "Local",
                fg = fg,
                bg = bg,
                showDot = true,
            )
        }
        Text(
            text = if (uiBanner.isNotEmpty()) uiBanner else sub,
            style = MaterialTheme.typography.bodySmall,
            color = TelemetryColors.TextSecondary,
        )
    }
}

private data class Quad<A, B, C, D>(val a: A, val b: B, val c: C, val d: D)

@Composable
private fun ActionPromptCard(
    title: String,
    body: String,
    ctaLabel: String,
    accent: Color,
    accentBg: Color,
    onClick: () -> Unit,
) {
    SurfaceCard(
        containerColor = accentBg,
        borderColor = accent.copy(alpha = 0.4f),
    ) {
        Text(title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold, color = accent)
        Text(body, style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextPrimary)
        Button(
            onClick = onClick,
            shape = RoundedCornerShape(10.dp),
            colors = ButtonDefaults.buttonColors(containerColor = accent, contentColor = Color(0xFF07131D)),
        ) {
            Text(ctaLabel, fontWeight = FontWeight.SemiBold)
        }
    }
}

@Composable
private fun ChecklistRow(
    icon: ImageVector,
    title: String,
    pillLabel: String,
    ok: Boolean,
    warnInsteadOfError: Boolean = true,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 4.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.weight(1f),
        ) {
            Icon(
                icon,
                contentDescription = null,
                tint = if (ok) TelemetryColors.Ok else TelemetryColors.TextSecondary,
                modifier = Modifier.size(18.dp),
            )
            Text(
                title,
                style = MaterialTheme.typography.bodyMedium,
                color = TelemetryColors.TextPrimary,
            )
        }
        val (fg, bg) = when {
            ok -> TelemetryColors.Ok to TelemetryColors.OkBg
            warnInsteadOfError -> TelemetryColors.Warn to TelemetryColors.WarnBg
            else -> TelemetryColors.Err to TelemetryColors.ErrBg
        }
        StatusPill(label = pillLabel, fg = fg, bg = bg)
    }
}

private fun formatTimestamp(utcMs: Long): String {
    if (utcMs <= 0L) return "Never"
    return SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date(utcMs))
}
