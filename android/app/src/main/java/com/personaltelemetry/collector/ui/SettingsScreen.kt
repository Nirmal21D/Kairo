package com.personaltelemetry.collector.ui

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
import androidx.compose.material.icons.rounded.Lock
import androidx.compose.material.icons.rounded.Visibility
import androidx.compose.material.icons.rounded.VisibilityOff
import androidx.compose.material.icons.rounded.VpnKey
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.network.TailnetUrlValidator
import com.personaltelemetry.collector.ui.theme.StatusPill
import com.personaltelemetry.collector.ui.theme.SurfaceCard
import com.personaltelemetry.collector.ui.theme.TelemetryColors
import kotlinx.coroutines.launch

@Composable
fun SettingsScreen(
    app: TelemetryApp,
    padding: PaddingValues,
    onConfigSaved: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var urlInput by remember { mutableStateOf(app.settings.serverUrl) }
    var tokenInput by remember { mutableStateOf(app.settings.getDeviceToken()) }
    var showToken by remember { mutableStateOf(false) }
    var testResult by remember { mutableStateOf("") }
    var testSuccess by remember { mutableStateOf<Boolean?>(null) }

    val urlCheck = TailnetUrlValidator.validate(urlInput)

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 16.dp, vertical = 12.dp)
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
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
                        tint = TelemetryColors.Cyan,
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
                label = { Text("Server URL (e.g. http://100.75.204.81:8080)") },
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
                Text(
                    urlCheck.error,
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.Err,
                )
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

        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    Icons.Rounded.Lock,
                    contentDescription = null,
                    tint = TelemetryColors.Ok,
                    modifier = Modifier.size(18.dp),
                )
                Text(
                    "Security & Privacy Boundaries",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                )
            }
            Text(
                "• Token is encrypted on-device with AndroidKeyStore AES-256-GCM.",
                style = MaterialTheme.typography.bodySmall,
                color = TelemetryColors.TextSecondary,
            )
            Text(
                "• Cleartext HTTP is blocked globally except your configured Tailscale host.",
                style = MaterialTheme.typography.bodySmall,
                color = TelemetryColors.TextSecondary,
            )
            Text(
                "• Cloud backup and device-transfer extraction are disabled (allowBackup=false).",
                style = MaterialTheme.typography.bodySmall,
                color = TelemetryColors.TextSecondary,
            )
            Spacer(Modifier.height(2.dp))
            Text(
                "Package names & hourly step counts only — zero window titles, keystrokes, or screen content.",
                style = MaterialTheme.typography.bodySmall,
                color = TelemetryColors.TextMuted,
            )
        }
    }
}
