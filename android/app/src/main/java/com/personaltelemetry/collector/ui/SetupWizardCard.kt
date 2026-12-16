package com.personaltelemetry.collector.ui

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.QrCodeScanner
import androidx.compose.material.icons.rounded.RadioButtonUnchecked
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.data.SettingsDiagnosticsSnapshot
import com.personaltelemetry.collector.health.BackgroundHealthReport
import com.personaltelemetry.collector.health.HealthConnectStatus
import com.personaltelemetry.collector.health.OneUiSettingsIntents
import com.personaltelemetry.collector.network.IngestClient
import com.personaltelemetry.collector.network.PairClaimResult
import com.personaltelemetry.collector.ui.theme.StatusPill
import com.personaltelemetry.collector.ui.theme.SurfaceCard
import com.personaltelemetry.collector.ui.theme.TelemetryColors
import com.personaltelemetry.collector.usage.UsagePermissionHelper
import kotlinx.coroutines.launch

@Composable
fun SetupWizardCard(
    app: TelemetryApp,
    diagnostics: SettingsDiagnosticsSnapshot,
    urlValid: Boolean,
    usageAccessGranted: Boolean,
    bgHealth: BackgroundHealthReport,
    hcStatus: HealthConnectStatus,
    privateAppsCount: Int,
    onBanner: (String) -> Unit,
    onRefreshAll: () -> Unit,
    onOpenPrivacyTab: () -> Unit,
    onOpenSettingsTab: () -> Unit,
    onRequestHealthPermissions: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()

    val paired = diagnostics.configured && urlValid
    val permissionsReady = usageAccessGranted && bgHealth.batteryUnrestricted
    val doneSteps = listOf(
        bgHealth.tailscaleVpnActive,
        paired,
        permissionsReady,
        diagnostics.hasCompletedAppReview,
    ).count { it }

    val qrLauncher = rememberLauncherForActivityResult(ScanContract()) { result ->
        val contents = result.contents ?: return@rememberLauncherForActivityResult
        val parsed = IngestClient.parsePairingUri(contents)
        if (parsed == null) {
            onBanner("Unrecognized QR payload; open Settings to enter code manually.")
            return@rememberLauncherForActivityResult
        }
        scope.launch {
            when (val res = app.ingestClient.claimPairingCode(parsed.first, parsed.second)) {
                is PairClaimResult.Ok -> {
                    app.settings.serverUrl = parsed.first
                    app.settings.setDeviceToken(res.response.bearerToken)
                    app.settings.markConfiguredIfReady()
                    onRefreshAll()
                    onBanner("Paired as ${res.response.deviceName}")
                }
                is PairClaimResult.Error -> onBanner("Pairing failed: ${res.message}")
            }
        }
    }

    SurfaceCard(
        containerColor = TelemetryColors.Surface,
        borderColor = TelemetryColors.Accent.copy(alpha = 0.45f),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "First-Run Setup",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )
            StatusPill(
                label = "$doneSteps / 4 ready",
                fg = TelemetryColors.AccentStrong,
                bg = TelemetryColors.AccentBg,
            )
        }

        // Step 1: Network (Tailscale)
        WizardStepRow(
            done = bgHealth.tailscaleVpnActive,
            title = "1. Network — Tailscale",
            subtitle = if (bgHealth.tailscaleVpnActive) "Tailnet VPN active." else "Connect Tailscale so events stay on your tailnet.",
            actionLabel = if (bgHealth.tailscaleVpnActive) null else "Open Tailscale",
            onAction = {
                if (!OneUiSettingsIntents.openTailscaleApp(context)) {
                    onBanner("Install Tailscale from Google Play first.")
                }
            },
        )

        // Step 2: Pair Hub
        WizardStepRow(
            done = paired,
            title = "2. Pair Hub",
            subtitle = if (paired) "Paired to ${diagnostics.serverUrl}." else "Scan the QR code from Settings → Devices on your hub.",
            actionLabel = if (paired) null else "Scan QR",
            onAction = {
                val opts = ScanOptions().apply {
                    setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                    setPrompt("Scan Kairo pairing QR from Settings → Devices")
                    setBeepEnabled(false)
                    setOrientationLocked(false)
                }
                qrLauncher.launch(opts)
            },
            secondaryLabel = if (paired) null else "Manual",
            onSecondary = onOpenSettingsTab,
        )

        // Step 3: Permissions
        val hcNeedsPerms = hcStatus.available && !hcStatus.readStepsGranted
        WizardStepRow(
            done = permissionsReady,
            title = "3. Permissions",
            subtitle = buildString {
                append(if (usageAccessGranted) "Usage Access OK" else "Usage Access needed")
                append(" · ")
                append(if (bgHealth.batteryUnrestricted) "Battery Unrestricted" else "Battery Restricted")
                if (hcNeedsPerms) {
                    append(" · Health Connect optional")
                }
            },
            actionLabel = when {
                !usageAccessGranted -> "Usage Access"
                !bgHealth.batteryUnrestricted -> "Battery"
                hcNeedsPerms -> "Health"
                else -> null
            },
            onAction = {
                when {
                    !usageAccessGranted -> UsagePermissionHelper.openUsageAccessSettings(context)
                    !bgHealth.batteryUnrestricted -> OneUiSettingsIntents.openBatteryOptimizationList(context)
                    hcNeedsPerms -> onRequestHealthPermissions()
                }
            },
        )

        // Step 4: Privacy Review
        WizardStepRow(
            done = diagnostics.hasCompletedAppReview,
            title = "4. Privacy Review",
            subtitle = "$privateAppsCount apps pre-shielded as (private). Confirm or adjust.",
            actionLabel = if (diagnostics.hasCompletedAppReview) null else "Review Apps",
            onAction = onOpenPrivacyTab,
        )
    }
}

@Composable
private fun WizardStepRow(
    done: Boolean,
    title: String,
    subtitle: String,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null,
    secondaryLabel: String? = null,
    onSecondary: (() -> Unit)? = null,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            imageVector = if (done) Icons.Rounded.CheckCircle else Icons.Rounded.RadioButtonUnchecked,
            contentDescription = null,
            tint = if (done) TelemetryColors.Ok else TelemetryColors.AccentStrong,
            modifier = Modifier.size(20.dp),
        )
        Column(modifier = Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
            Text(subtitle, style = MaterialTheme.typography.bodySmall, color = TelemetryColors.TextSecondary)
        }
        if (secondaryLabel != null && onSecondary != null) {
            OutlinedButton(
                onClick = onSecondary,
                shape = RoundedCornerShape(10.dp),
            ) {
                Text(secondaryLabel)
            }
        }
        if (actionLabel != null && onAction != null) {
            Button(
                onClick = onAction,
                shape = RoundedCornerShape(10.dp),
            ) {
                if (actionLabel == "Scan QR") {
                    Icon(Icons.Rounded.QrCodeScanner, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(Modifier.width(4.dp))
                }
                Text(actionLabel)
            }
        }
    }
}
