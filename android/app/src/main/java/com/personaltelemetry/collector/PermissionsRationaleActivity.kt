package com.personaltelemetry.collector

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.personaltelemetry.collector.ui.theme.SurfaceCard
import com.personaltelemetry.collector.ui.theme.TelemetryColors
import com.personaltelemetry.collector.ui.theme.TelemetryTheme

/**
 * Mandatory Health Connect rationale & privacy usage screen (Android 13 rationale intent
 * and Android 14+ `VIEW_PERMISSION_USAGE` activity-alias target).
 */
class PermissionsRationaleActivity : ComponentActivity() {
    @OptIn(ExperimentalMaterial3Api::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            TelemetryTheme {
                Scaffold(
                    containerColor = TelemetryColors.Bg,
                    topBar = {
                        TopAppBar(
                            title = { Text("Health Connect Privacy Rationale") },
                            colors = TopAppBarDefaults.topAppBarColors(containerColor = TelemetryColors.Bg),
                        )
                    },
                ) { padding ->
                    Column(
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(padding)
                            .padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        SurfaceCard(modifier = Modifier.fillMaxWidth()) {
                            Text(
                                "How Personal Telemetry Uses Steps",
                                style = MaterialTheme.typography.titleMedium,
                            )
                            Text(
                                "• Reads only step totals (READ_STEPS) and optional background sync updates (READ_HEALTH_DATA_IN_BACKGROUND).",
                                style = MaterialTheme.typography.bodyMedium,
                                color = TelemetryColors.TextSecondary,
                            )
                            Text(
                                "• Never reads workouts, heart rate, sleep, location, or third-party cloud telemetry.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = TelemetryColors.TextSecondary,
                            )
                            Text(
                                "• Step counts are stored locally in an encrypted-token queue and uploaded solely to your own Tailscale server.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = TelemetryColors.TextSecondary,
                            )
                            Text(
                                "• Background read allows periodic WorkManager syncs to include steps without opening the app.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = TelemetryColors.TextSecondary,
                            )
                        }
                        Button(
                            onClick = { finish() },
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text("Close")
                        }
                    }
                }
            }
        }
    }
}
