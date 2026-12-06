package com.personaltelemetry.collector

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.UlidGenerator
import com.personaltelemetry.collector.network.TailnetUrlValidator
import com.personaltelemetry.collector.sync.IngestSyncWorker
import kotlinx.coroutines.launch
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val app = application as TelemetryApp
        setContent {
            MaterialTheme(colorScheme = darkColorScheme()) {
                CollectorScreen(app)
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun CollectorScreen(app: TelemetryApp) {
    var selectedTab by remember { mutableIntStateOf(0) }
    val state by app.queueDao.observeState().collectAsState(initial = null)
    val pendingCount by app.queueDao.observePendingCount().collectAsState(initial = 0)
    val quarantinedCount by app.queueDao.observeQuarantinedCount().collectAsState(initial = 0)
    val recentQuarantined by app.queueDao.observeRecentQuarantined().collectAsState(initial = emptyList())
    val scope = rememberCoroutineScope()

    LaunchedEffect(Unit) {
        app.queueDao.ensureInitialized()
    }

    var uiBanner by remember { mutableStateOf("") }

    Scaffold(
        topBar = { TopAppBar(title = { Text("Personal Telemetry (M1)") }) },
        bottomBar = {
            NavigationBar {
                NavigationBarItem(
                    selected = selectedTab == 0,
                    onClick = { selectedTab = 0 },
                    icon = {},
                    label = { Text("Setup & Health") },
                )
                NavigationBarItem(
                    selected = selectedTab == 1,
                    onClick = { selectedTab = 1 },
                    icon = {},
                    label = { Text("Settings") },
                )
            }
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .padding(16.dp)
                .verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (selectedTab == 0) {
                val authWarn = app.settings.authErrorWarning
                if (authWarn.isNotEmpty()) {
                    Card(
                        colors = CardDefaults.cardColors(
                            containerColor = MaterialTheme.colorScheme.errorContainer,
                        ),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            authWarn,
                            modifier = Modifier.padding(12.dp),
                            color = MaterialTheme.colorScheme.onErrorContainer,
                        )
                    }
                }

                Card(modifier = Modifier.fillMaxWidth()) {
                    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text("Sync & Queue Status", style = MaterialTheme.typography.titleMedium)
                        Text("Server: ${app.settings.serverUrl.ifEmpty { "(not configured — open Settings)" }}")
                        Text("Epoch: ${state?.epoch ?: "..."}")
                        Text("Next seq: ${state?.nextSeq ?: 1}")
                        Text("Queued events: $pendingCount | Quarantined: $quarantinedCount")
                        val syncTime = app.settings.lastSyncUtcMs.let { ts ->
                            if (ts <= 0L) "Never"
                            else SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date(ts))
                        }
                        Text("Last sync ($syncTime): ${app.settings.lastSyncStatus}")
                        if (uiBanner.isNotEmpty()) {
                            Spacer(Modifier.height(4.dp))
                            Text(uiBanner, color = MaterialTheme.colorScheme.primary)
                        }
                    }
                }

                Row(horizontalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxWidth()) {
                    Button(
                        modifier = Modifier.weight(1f),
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
                                IngestSyncWorker.enqueueImmediate(app)
                                uiBanner = "Queued test event seq=${inserted.first().seq}; WorkManager sync triggered."
                            }
                        },
                    ) {
                        Text("Send Test Event")
                    }

                    OutlinedButton(
                        modifier = Modifier.weight(1f),
                        onClick = {
                            IngestSyncWorker.enqueueImmediate(app)
                            uiBanner = "Triggered WorkManager sync."
                        },
                    ) {
                        Text("Sync Now")
                    }
                }

                Card(modifier = Modifier.fillMaxWidth()) {
                    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("Setup & Health Checklist", style = MaterialTheme.typography.titleMedium)
                        Text("1. Server URL & Token configured: ${if (app.settings.isConfigured()) "OK" else "Pending"}")
                        Text("2. Tailscale URL guard: ${if (TailnetUrlValidator.validate(app.settings.serverUrl).valid) "OK" else "Pending"}")
                        Text("3. Usage Data Access (M2): coming in Milestone 2")
                        Text("4. One UI Unrestricted Battery (M3): coming in Milestone 3")
                        Text("5. Health Connect Steps (M4): coming in Milestone 4")
                    }
                }

                if (recentQuarantined.isNotEmpty()) {
                    Card(modifier = Modifier.fillMaxWidth()) {
                        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text("Recent Quarantined Events (400)", style = MaterialTheme.typography.titleMedium)
                            recentQuarantined.take(5).forEach { q ->
                                Text("seq=${q.seq} | HTTP ${q.httpStatus}: ${q.reason}", style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
            } else {
                var urlInput by remember { mutableStateOf(app.settings.serverUrl) }
                var tokenInput by remember { mutableStateOf(app.settings.getDeviceToken()) }
                var testResult by remember { mutableStateOf("") }

                Text("Server & Token Settings", style = MaterialTheme.typography.titleMedium)
                OutlinedTextField(
                    value = urlInput,
                    onValueChange = { urlInput = it },
                    label = { Text("Server URL (e.g. http://100.75.204.81:8080)") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = tokenInput,
                    onValueChange = { tokenInput = it },
                    label = { Text("Device Bearer Token (pth_...)") },
                    visualTransformation = PasswordVisualTransformation(),
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )

                val urlCheck = TailnetUrlValidator.validate(urlInput)
                if (urlInput.isNotBlank() && !urlCheck.valid) {
                    Text(urlCheck.error, color = MaterialTheme.colorScheme.error)
                }

                Button(
                    modifier = Modifier.fillMaxWidth(),
                    onClick = {
                        scope.launch {
                            app.settings.serverUrl = urlInput
                            app.settings.setDeviceToken(tokenInput)
                            testResult = "Testing connection..."
                            val res = app.ingestClient.testConnection(urlInput, tokenInput)
                            testResult = res.message
                            if (res.ok) {
                                app.settings.authErrorWarning = ""
                            }
                        }
                    },
                ) {
                    Text("Save & Test Connection")
                }

                if (testResult.isNotEmpty()) {
                    Card(modifier = Modifier.fillMaxWidth()) {
                        Text(testResult, modifier = Modifier.padding(12.dp))
                    }
                }
            }
        }
    }
}
