package com.personaltelemetry.collector.ui

import androidx.activity.compose.rememberLauncherForActivityResult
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
import androidx.compose.material.icons.rounded.ExpandLess
import androidx.compose.material.icons.rounded.ExpandMore
import androidx.compose.material.icons.rounded.Lock
import androidx.compose.material.icons.rounded.QrCodeScanner
import androidx.compose.material.icons.rounded.Shield
import androidx.compose.material.icons.rounded.Smartphone
import androidx.compose.material.icons.rounded.Visibility
import androidx.compose.material.icons.rounded.VisibilityOff
import androidx.compose.material.icons.rounded.VpnKey
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.QuarantinedEventEntity
import com.personaltelemetry.collector.data.SettingsDiagnosticsSnapshot
import com.personaltelemetry.collector.data.UlidGenerator
import com.personaltelemetry.collector.health.BackgroundHealthReport
import com.personaltelemetry.collector.health.HealthConnectStatus
import com.personaltelemetry.collector.health.OneUiSettingsIntents
import com.personaltelemetry.collector.health.StepsCollector
import com.personaltelemetry.collector.network.IngestClient
import com.personaltelemetry.collector.network.PairClaimResult
import com.personaltelemetry.collector.network.TailnetUrlValidator
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import com.personaltelemetry.collector.sync.IngestSyncWorker
import com.personaltelemetry.collector.ui.theme.StatusPill
import com.personaltelemetry.collector.ui.theme.SurfaceCard
import com.personaltelemetry.collector.ui.theme.TelemetryColors
import kotlinx.coroutines.launch
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

@Composable
fun SettingsScreen(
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
    onConfigSaved: () -> Unit,
    onRequestHealthPermissions: () -> Unit,
    onBanner: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var urlInput by remember { mutableStateOf(app.settings.serverUrl) }
    var tokenInput by remember { mutableStateOf(app.settings.getDeviceToken()) }
    var pairCodeInput by remember { mutableStateOf("") }
    var showToken by remember { mutableStateOf(false) }
    var testResult by remember { mutableStateOf("") }
    var testSuccess by remember { mutableStateOf<Boolean?>(null) }
    var diagnosticsExpanded by remember { mutableStateOf(false) }

    suspend fun claimAndSave(targetUrl: String, code: String) {
        testSuccess = null
        testResult = "Claiming pairing code…"
        when (val res = app.ingestClient.claimPairingCode(targetUrl, code)) {
            is PairClaimResult.Ok -> {
                urlInput = targetUrl
                tokenInput = res.response.bearerToken
                pairCodeInput = ""
                app.settings.serverUrl = targetUrl
                app.settings.setDeviceToken(res.response.bearerToken)
                app.settings.markConfiguredIfReady()
                onConfigSaved()
                testSuccess = true
                testResult = "Paired as ${res.response.deviceName} (${res.response.tokenPrefix}…)"
                onBanner("Paired device ${res.response.deviceName}")
            }
            is PairClaimResult.Error -> {
                testSuccess = false
                testResult = res.message
            }
        }
    }

    val qrScannerLauncher = rememberLauncherForActivityResult(ScanContract()) { result ->
        val contents = result.contents ?: return@rememberLauncherForActivityResult
        val parsed = IngestClient.parsePairingUri(contents)
        if (parsed != null) {
            urlInput = parsed.first
            pairCodeInput = parsed.second
            scope.launch { claimAndSave(parsed.first, parsed.second) }
        } else {
            pairCodeInput = contents.trim()
            testSuccess = false
            testResult = "Scanned code; enter Server URL above and tap Claim Code."
        }
    }

    val urlCheck = TailnetUrlValidator.validate(urlInput)
    val urlValid = TailnetUrlValidator.validate(diagnostics.serverUrl).valid
    val retentionHours = diagnostics.observedRetentionHours()

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 16.dp, vertical = 12.dp)
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // 1. Tailscale Hub Connection
        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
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
                        Icons.Rounded.VpnKey,
                        contentDescription = null,
                        tint = TelemetryColors.Accent,
                        modifier = Modifier.size(18.dp),
                    )
                    Text(
                        "Tailscale Hub Connection",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
                if (urlInput.isNotBlank()) {
                    StatusPill(
                        label = if (urlCheck.valid) "Tailnet valid" else "Blocked host",
                        fg = if (urlCheck.valid) TelemetryColors.Ok else TelemetryColors.Err,
                        bg = if (urlCheck.valid) TelemetryColors.OkBg else TelemetryColors.ErrBg,
                    )
                }
            }

            OutlinedTextField(
                value = urlInput,
                onValueChange = { urlInput = it },
                label = { Text("Server URL (e.g. http://100.64.0.1:8080)") },
                singleLine = true,
                shape = RoundedCornerShape(12.dp),
                modifier = Modifier.fillMaxWidth(),
            )

            OutlinedTextField(
                value = tokenInput,
                onValueChange = { tokenInput = it },
                label = { Text("Device Bearer Token (pth_…)") },
                visualTransformation = if (showToken) VisualTransformation.None else PasswordVisualTransformation(),
                trailingIcon = {
                    IconButton(onClick = { showToken = !showToken }) {
                        Icon(
                            if (showToken) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility,
                            contentDescription = if (showToken) "Hide token" else "Reveal token",
                        )
                    }
                },
                singleLine = true,
                shape = RoundedCornerShape(12.dp),
                modifier = Modifier.fillMaxWidth(),
            )

            if (urlInput.isNotBlank() && !urlCheck.valid) {
                Text(urlCheck.error, style = MaterialTheme.typography.bodySmall, color = TelemetryColors.Err)
            }

            OutlinedTextField(
                value = pairCodeInput,
                onValueChange = { pairCodeInput = it },
                label = { Text("Pairing Code (KAIRO-XXXX-XXXX)") },
                singleLine = true,
                shape = RoundedCornerShape(12.dp),
                modifier = Modifier.fillMaxWidth(),
            )

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedButton(
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(12.dp),
                    onClick = {
                        val opts = ScanOptions().apply {
                            setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                            setPrompt("Scan Kairo pairing QR from Settings → Devices")
                            setBeepEnabled(false)
                            setOrientationLocked(false)
                        }
                        qrScannerLauncher.launch(opts)
                    },
                ) {
                    Icon(Icons.Rounded.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.size(6.dp))
                    Text("Scan QR")
                }
                Button(
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(12.dp),
                    enabled = urlInput.isNotBlank() && pairCodeInput.isNotBlank(),
                    onClick = { scope.launch { claimAndSave(urlInput, pairCodeInput) } },
                ) {
                    Text("Claim Code")
                }
            }

            Button(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(48.dp),
                shape = RoundedCornerShape(12.dp),
                onClick = {
                    scope.launch {
                        app.settings.serverUrl = urlInput
                        app.settings.setDeviceToken(tokenInput)
                        app.settings.markConfiguredIfReady()
                        onConfigSaved()
                        testSuccess = null
                        testResult = "Testing connection…"
                        val res = app.ingestClient.testConnection(urlInput, tokenInput)
                        testSuccess = res.ok
                        testResult = res.message
                        if (res.ok) {
                            app.settings.authErrorWarning = ""
                        }
                    }
                },
            ) {
                Text("Save & Test Connection", fontWeight = FontWeight.SemiBold)
            }

            if (testResult.isNotEmpty()) {
                val (fg, bg) = when (testSuccess) {
                    true -> TelemetryColors.Ok to TelemetryColors.OkBg
                    false -> TelemetryColors.Err to TelemetryColors.ErrBg
                    null -> TelemetryColors.TextSecondary to TelemetryColors.SurfaceHigh
                }
                SurfaceCard(
                    containerColor = bg,
                    borderColor = fg.copy(alpha = 0.4f),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(testResult, style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextPrimary)
                }
            }
        }

        // 2. Permissions & Background Health Checklist (relocated cleanly from Home)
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

            ChecklistRow(
                icon = Icons.Rounded.VpnKey,
                title = "Tailscale Hub",
                pillLabel = when {
                    !diagnostics.configured || !urlValid -> "Setup"
                    bgHealth.tailscaleVpnActive -> "Connected"
                    else -> "VPN off"
                },
                ok = diagnostics.configured && urlValid && bgHealth.tailscaleVpnActive,
            )
            HorizontalDivider(color = TelemetryColors.Border)

            ChecklistRow(
                icon = Icons.Rounded.Smartphone,
                title = "Usage Data Access",
                pillLabel = if (usageAccessGranted) "Active" else "Enable",
                ok = usageAccessGranted,
            )
            HorizontalDivider(color = TelemetryColors.Border)

            ChecklistRow(
                icon = Icons.Rounded.Shield,
                title = "App Privacy Review",
                pillLabel = if (diagnostics.hasCompletedAppReview) "$privateAppsCount private" else "Review",
                ok = diagnostics.hasCompletedAppReview,
            )
            HorizontalDivider(color = TelemetryColors.Border)

            ChecklistRow(
                icon = Icons.Rounded.BatteryChargingFull,
                title = "One UI Battery (${bgHealth.standbyBucketLabel})",
                pillLabel = if (bgHealth.overallOk) "Unrestricted" else "Action needed",
                ok = bgHealth.overallOk,
            )
            HorizontalDivider(color = TelemetryColors.Border)

            ChecklistRow(
                icon = Icons.AutoMirrored.Rounded.DirectionsWalk,
                title = "Health Connect",
                pillLabel = when {
                    hcStatus.readStepsGranted && (!hcStatus.backgroundReadSupported || hcStatus.backgroundReadGranted) ->
                        "Steps + ${hcStatus.extendedGrantedCount}/4"
                    hcStatus.readStepsGranted -> "FG only"
                    else -> "Grant"
                },
                ok = hcStatus.readStepsGranted && (!hcStatus.backgroundReadSupported || hcStatus.backgroundReadGranted),
            )

            val needsExtendedHc = hcStatus.available &&
                hcStatus.extendedGrantedCount < StepsCollector.EXTENDED_HEALTH_PERMISSIONS.size
            if (!bgHealth.batteryUnrestricted || !bgHealth.tailscaleVpnActive || !hcStatus.readStepsGranted ||
                (hcStatus.backgroundReadSupported && !hcStatus.backgroundReadGranted) || needsExtendedHc
            ) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    if (!bgHealth.batteryUnrestricted) {
                        Button(
                            modifier = Modifier.weight(1f),
                            onClick = { OneUiSettingsIntents.requestUnrestrictedBattery(context) },
                        ) {
                            Text("Set Unrestricted")
                        }
                    }
                    if (!hcStatus.readStepsGranted || (hcStatus.backgroundReadSupported && !hcStatus.backgroundReadGranted) || needsExtendedHc) {
                        Button(
                            modifier = Modifier.weight(1f),
                            onClick = {
                                if (hcStatus.available) onRequestHealthPermissions()
                                else StepsCollector.openHealthConnectUpdateOrSettings(context)
                            },
                        ) {
                            val label = when {
                                !hcStatus.readStepsGranted -> "Grant Steps"
                                hcStatus.backgroundReadSupported && !hcStatus.backgroundReadGranted -> "Grant BG Steps"
                                else -> "Grant Health (${hcStatus.extendedGrantedCount}/4)"
                            }
                            Text(label)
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
        }

        // 3. Technical Queue & Diagnostics
        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { diagnosticsExpanded = !diagnosticsExpanded },
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Technical Queue & Diagnostics",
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
                    Text("State: ${if (isPaused) "PAUSED" else "ACTIVE"} | Epoch: $stateEpoch", style = MaterialTheme.typography.bodySmall)
                    Text("Next seq: $nextSeq | Pending: $pendingCount | Quarantined: $quarantinedCount", style = MaterialTheme.typography.bodySmall)
                    Text("Last collect (${formatTimestamp(diagnostics.lastCollectUtcMs)}): ${diagnostics.lastCollectStatus}", style = MaterialTheme.typography.bodySmall)
                    Text("Last sync (${formatTimestamp(diagnostics.lastSyncUtcMs)}): ${diagnostics.lastSyncStatus}", style = MaterialTheme.typography.bodySmall)
                    Text("Last steps (${formatTimestamp(diagnostics.lastStepsUtcMs)}): ${diagnostics.lastStepsStatus}", style = MaterialTheme.typography.bodySmall)
                    val retLabel = retentionHours?.let {
                        String.format(Locale.US, "%.1f hours observed on A33 UsageEvents buffer", it)
                    } ?: "Sampling UsageEvents retention…"
                    Text("Device retention: $retLabel", style = MaterialTheme.typography.bodySmall)
                    Text("Workers: Collect=$collectWorkState | Sync=$syncWorkState", style = MaterialTheme.typography.bodySmall)

                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(top = 4.dp)) {
                        OutlinedButton(
                            modifier = Modifier.weight(1f),
                            onClick = { OneUiSettingsIntents.openAppInfoSettings(context) },
                        ) { Text("App Info") }
                        OutlinedButton(
                            modifier = Modifier.weight(1f),
                            onClick = { StepsCollector.openHealthConnectUpdateOrSettings(context) },
                        ) { Text("Health Connect") }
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
                                onBanner("Queued diagnostic event seq=${inserted.first().seq}")
                            }
                        },
                    ) { Text("Send Diagnostic Test Event") }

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

        // 4. Security & Privacy Boundaries
        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(Icons.Rounded.Lock, contentDescription = null, tint = TelemetryColors.Ok, modifier = Modifier.size(18.dp))
                Text("Security & Privacy Boundaries", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
            }
            Text("• Token is encrypted on-device with AndroidKeyStore AES-256-GCM.", style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextSecondary)
            Text("• Cleartext HTTP is blocked globally except your configured Tailscale host.", style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextSecondary)
            Text("• Cloud backup and device-transfer extraction are disabled (allowBackup=false).", style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextSecondary)
            Spacer(Modifier.height(2.dp))
            Text(
                "Package names, notification counts & step totals only — zero NotificationListenerService, keystrokes, or screen content.",
                style = MaterialTheme.typography.bodySmall,
                color = TelemetryColors.TextMuted,
            )
        }
    }
}

@Composable
private fun ChecklistRow(
    icon: ImageVector,
    title: String,
    pillLabel: String,
    ok: Boolean,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 3.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.weight(1f),
        ) {
            Icon(icon, contentDescription = null, tint = if (ok) TelemetryColors.Ok else TelemetryColors.TextSecondary, modifier = Modifier.size(18.dp))
            Text(title, style = MaterialTheme.typography.bodyMedium, color = TelemetryColors.TextPrimary)
        }
        StatusPill(
            label = pillLabel,
            fg = if (ok) TelemetryColors.Ok else TelemetryColors.Warn,
            bg = if (ok) TelemetryColors.OkBg else TelemetryColors.WarnBg,
        )
    }
}

private fun formatTimestamp(utcMs: Long): String {
    if (utcMs <= 0L) return "Never"
    return SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date(utcMs))
}
