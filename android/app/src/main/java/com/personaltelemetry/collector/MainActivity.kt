package com.personaltelemetry.collector

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Dashboard
import androidx.compose.material.icons.rounded.Shield
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.PermissionController
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.work.WorkInfo
import androidx.work.WorkManager
import com.personaltelemetry.collector.data.PrivacyMode
import com.personaltelemetry.collector.health.BatteryCollector
import com.personaltelemetry.collector.health.HealthConnectStatus
import com.personaltelemetry.collector.health.OneUiHealthChecker
import com.personaltelemetry.collector.health.StepsCollectOutcome
import com.personaltelemetry.collector.health.StepsCollector
import com.personaltelemetry.collector.sync.IngestSyncWorker
import com.personaltelemetry.collector.sync.UsageCollectWorker
import com.personaltelemetry.collector.ui.AppPrivacyScreen
import com.personaltelemetry.collector.ui.HomeScreen
import com.personaltelemetry.collector.ui.SettingsScreen
import com.personaltelemetry.collector.ui.theme.StatusPill
import com.personaltelemetry.collector.ui.theme.TelemetryColors
import com.personaltelemetry.collector.ui.theme.TelemetryTheme
import com.personaltelemetry.collector.usage.CollectOutcome
import com.personaltelemetry.collector.usage.DailyPhoneInsights
import com.personaltelemetry.collector.usage.UsageCollector
import com.personaltelemetry.collector.usage.UsagePermissionHelper
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val app = application as TelemetryApp
        setContent {
            TelemetryTheme {
                CollectorScreen(app = app, activityLifecycle = lifecycle)
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun CollectorScreen(
    app: TelemetryApp,
    activityLifecycle: Lifecycle,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()

    var selectedTab by remember { mutableIntStateOf(0) }
    val state by app.queueDao.observeState().collectAsState(initial = null)
    val pendingCount by app.queueDao.observePendingCount().collectAsState(initial = 0)
    val quarantinedCount by app.queueDao.observeQuarantinedCount().collectAsState(initial = 0)
    val recentQuarantined by app.queueDao.observeRecentQuarantined().collectAsState(initial = emptyList())
    val privacyRules by app.queueDao.observePrivacyRules().collectAsState(initial = emptyList())
    val diagnostics by app.settings.diagnosticsFlow.collectAsState()

    val workManager = remember(context) { WorkManager.getInstance(context) }
    val collectWorkInfos by workManager
        .getWorkInfosForUniqueWorkFlow(UsageCollectWorker.PERIODIC_COLLECT_WORK_NAME)
        .collectAsState(initial = emptyList())
    val syncWorkInfos by workManager
        .getWorkInfosForUniqueWorkFlow(IngestSyncWorker.PERIODIC_WORK_NAME)
        .collectAsState(initial = emptyList())

    var usageAccessGranted by remember { mutableStateOf(UsagePermissionHelper.hasUsageAccess(context)) }
    var bgHealth by remember { mutableStateOf(OneUiHealthChecker.inspect(context)) }
    var hcStatus by remember {
        mutableStateOf(
            HealthConnectStatus(
                sdkStatus = HealthConnectClient.SDK_UNAVAILABLE,
                available = false,
                updateRequired = false,
                readStepsGranted = false,
                backgroundReadSupported = false,
                backgroundReadGranted = false,
            ),
        )
    }
    var uiBanner by remember { mutableStateOf("") }
    var dailyInsights by remember { mutableStateOf(DailyPhoneInsights()) }

    fun refreshSystemChecks() {
        usageAccessGranted = UsagePermissionHelper.hasUsageAccess(context)
        bgHealth = OneUiHealthChecker.inspect(context)
        scope.launch {
            hcStatus = withContext(Dispatchers.IO) { StepsCollector.inspectStatus(context) }
            dailyInsights = withContext(Dispatchers.IO) {
                UsageCollector.computeTodayInsights(context, app.queueDao)
            }
        }
    }

    val healthConnectPermLauncher = rememberLauncherForActivityResult(
        contract = PermissionController.createRequestPermissionResultContract(),
    ) { _ ->
        scope.launch {
            val latestStatus = withContext(Dispatchers.IO) { StepsCollector.inspectStatus(context) }
            hcStatus = latestStatus
            if (latestStatus.readStepsGranted) {
                val out = withContext(Dispatchers.IO) {
                    StepsCollector.collectOnce(
                        context = context,
                        dao = app.queueDao,
                        settings = app.settings,
                        inBackground = false,
                    )
                }
                if (out is StepsCollectOutcome.Collected && out.bucketsQueued > 0) {
                    IngestSyncWorker.enqueueImmediate(app, trigger = "manual", collectBeforeFlush = false)
                }
            }
        }
    }

    LaunchedEffect(Unit) {
        app.queueDao.ensureInitialized()
        withContext(Dispatchers.IO) {
            UsageCollector.refreshInstalledAppsAndRules(context, app.queueDao)
        }
        refreshSystemChecks()
        while (true) {
            kotlinx.coroutines.delay(30_000L)
            dailyInsights = withContext(Dispatchers.IO) {
                UsageCollector.computeTodayInsights(context, app.queueDao)
            }
        }
    }

    DisposableEffect(activityLifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_START) {
                scope.launch {
                    val granted = UsagePermissionHelper.hasUsageAccess(context)
                    usageAccessGranted = granted
                    bgHealth = OneUiHealthChecker.inspect(context)
                    val latestHc = withContext(Dispatchers.IO) { StepsCollector.inspectStatus(context) }
                    hcStatus = latestHc

                    var shouldSync = false
                    if (granted) {
                        val out = withContext(Dispatchers.IO) {
                            UsageCollector.collectOnce(
                                context = context,
                                dao = app.queueDao,
                                settings = app.settings,
                                trigger = "app_open",
                            )
                        }
                        if (out is CollectOutcome.Collected) shouldSync = true
                    }
                    if (latestHc.readStepsGranted) {
                        val stepsOut = withContext(Dispatchers.IO) {
                            StepsCollector.collectOnce(
                                context = context,
                                dao = app.queueDao,
                                settings = app.settings,
                                inBackground = false,
                            )
                        }
                        if (stepsOut is StepsCollectOutcome.Collected && stepsOut.bucketsQueued > 0) {
                            shouldSync = true
                        }
                    }
                    val batQueued = withContext(Dispatchers.IO) {
                        BatteryCollector.collectIfChanged(context, app.queueDao, app.settings)
                    }
                    if (batQueued) shouldSync = true
                    if (shouldSync && app.settings.isConfigured()) {
                        IngestSyncWorker.enqueueImmediate(
                            app,
                            trigger = "app_open",
                            collectBeforeFlush = false,
                        )
                    }
                }
            } else if (event == Lifecycle.Event.ON_RESUME) {
                refreshSystemChecks()
            }
        }
        activityLifecycle.addObserver(observer)
        onDispose { activityLifecycle.removeObserver(observer) }
    }

    Scaffold(
        containerColor = TelemetryColors.Bg,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = TelemetryColors.Bg,
                    titleContentColor = TelemetryColors.TextPrimary,
                ),
                title = {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        val headerTitle = when (selectedTab) {
                            1 -> "Privacy"
                            2 -> "Settings"
                            else -> "Today"
                        }
                        Text(
                            headerTitle,
                            fontWeight = FontWeight.Bold,
                        )
                        StatusPill(
                            label = if (state?.isPaused == true) "Paused" else if (bgHealth.tailscaleVpnActive) "Live" else "Offline",
                            fg = if (state?.isPaused == true) TelemetryColors.Warn else if (bgHealth.tailscaleVpnActive) TelemetryColors.Ok else TelemetryColors.TextSecondary,
                            bg = if (state?.isPaused == true) TelemetryColors.WarnBg else if (bgHealth.tailscaleVpnActive) TelemetryColors.OkBg else TelemetryColors.SurfaceHigh,
                            showDot = true,
                        )
                    }
                },
            )
        },
        bottomBar = {
            val navItemColors = NavigationBarItemDefaults.colors(
                selectedIconColor = TelemetryColors.AccentStrong,
                selectedTextColor = TelemetryColors.AccentStrong,
                indicatorColor = TelemetryColors.AccentBg,
                unselectedIconColor = TelemetryColors.TextMuted,
                unselectedTextColor = TelemetryColors.TextMuted,
            )
            NavigationBar(
                containerColor = TelemetryColors.Surface,
            ) {
                NavigationBarItem(
                    selected = selectedTab == 0,
                    onClick = { selectedTab = 0 },
                    icon = { Icon(Icons.Rounded.Dashboard, contentDescription = null) },
                    label = { Text("Today") },
                    colors = navItemColors,
                )
                NavigationBarItem(
                    selected = selectedTab == 1,
                    onClick = { selectedTab = 1 },
                    icon = {
                        BadgedBox(
                            badge = {
                                if (!diagnostics.hasCompletedAppReview) {
                                    Badge(containerColor = TelemetryColors.Secondary)
                                }
                            },
                        ) {
                            Icon(Icons.Rounded.Shield, contentDescription = null)
                        }
                    },
                    label = { Text("Privacy") },
                    colors = navItemColors,
                )
                NavigationBarItem(
                    selected = selectedTab == 2,
                    onClick = { selectedTab = 2 },
                    icon = { Icon(Icons.Rounded.Tune, contentDescription = null) },
                    label = { Text("Settings") },
                    colors = navItemColors,
                )
            }
        },
    ) { padding ->
        when (selectedTab) {
            0 -> HomeScreen(
                app = app,
                padding = padding,
                diagnostics = diagnostics,
                dailyInsights = dailyInsights,
                isPaused = state?.isPaused ?: false,
                pendingCount = pendingCount,
                usageAccessGranted = usageAccessGranted,
                bgHealth = bgHealth,
                hcStatus = hcStatus,
                privateAppsCount = privacyRules.count { it.mode != PrivacyMode.VISIBLE.storageKey },
                totalAppsCount = privacyRules.size,
                uiBanner = uiBanner,
                onBanner = { uiBanner = it },
                onRefreshAll = { refreshSystemChecks() },
                onOpenPrivacyTab = { selectedTab = 1 },
                onOpenSettingsTab = { selectedTab = 2 },
                onRequestHealthPermissions = {
                    val perms = StepsCollector.permissionsToRequest(hcStatus)
                    healthConnectPermLauncher.launch(perms)
                },
            )
            1 -> AppPrivacyScreen(
                app = app,
                padding = padding,
                rules = privacyRules,
                appReviewDone = diagnostics.hasCompletedAppReview,
                onConfirmReview = { app.settings.hasCompletedAppReview = true },
                onRefreshApps = {
                    scope.launch {
                        withContext(Dispatchers.IO) {
                            UsageCollector.refreshInstalledAppsAndRules(context, app.queueDao)
                        }
                    }
                },
            )
            else -> SettingsScreen(
                app = app,
                padding = padding,
                diagnostics = diagnostics,
                stateEpoch = state?.epoch ?: "…",
                nextSeq = state?.nextSeq ?: 1L,
                isPaused = state?.isPaused ?: false,
                pendingCount = pendingCount,
                quarantinedCount = quarantinedCount,
                recentQuarantined = recentQuarantined,
                usageAccessGranted = usageAccessGranted,
                bgHealth = bgHealth,
                hcStatus = hcStatus,
                collectWorkState = formatWorkState(collectWorkInfos),
                syncWorkState = formatWorkState(syncWorkInfos),
                privateAppsCount = privacyRules.count { it.mode != PrivacyMode.VISIBLE.storageKey },
                onConfigSaved = { refreshSystemChecks() },
                onRequestHealthPermissions = {
                    val perms = StepsCollector.permissionsToRequest(hcStatus)
                    healthConnectPermLauncher.launch(perms)
                },
                onBanner = { uiBanner = it },
            )
        }
    }
}

private fun formatWorkState(infos: List<WorkInfo>): String {
    val active = infos.firstOrNull() ?: return "Not scheduled"
    return active.state.name
}
