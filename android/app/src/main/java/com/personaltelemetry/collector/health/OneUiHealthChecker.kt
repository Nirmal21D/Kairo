package com.personaltelemetry.collector.health

import android.app.usage.UsageStatsManager
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.PowerManager
import android.provider.Settings

data class BackgroundHealthInput(
    val ignoringBatteryOptimizations: Boolean,
    val standbyBucket: Int,
    val powerSaveMode: Boolean,
    val restrictBackgroundStatus: Int,
    val hasNetwork: Boolean,
    val hasVpnTransport: Boolean,
)

data class BackgroundHealthReport(
    val batteryUnrestricted: Boolean,
    val standbyBucketLabel: String,
    val standbyThrottled: Boolean,
    val dataSaverBlocking: Boolean,
    val powerSaveActive: Boolean,
    val hasNetwork: Boolean,
    val tailscaleVpnActive: Boolean,
    val overallOk: Boolean,
    val checklistSummary: String,
    val warnings: List<String>,
)

object BackgroundHealthEvaluator {
    const val BUCKET_EXEMPTED = 5
    const val BUCKET_ACTIVE = UsageStatsManager.STANDBY_BUCKET_ACTIVE // 10
    const val BUCKET_WORKING_SET = UsageStatsManager.STANDBY_BUCKET_WORKING_SET // 20
    const val BUCKET_FREQUENT = UsageStatsManager.STANDBY_BUCKET_FREQUENT // 30
    const val BUCKET_RARE = UsageStatsManager.STANDBY_BUCKET_RARE // 40
    const val BUCKET_RESTRICTED = UsageStatsManager.STANDBY_BUCKET_RESTRICTED // 45

    fun evaluate(input: BackgroundHealthInput): BackgroundHealthReport {
        val bucketLabel = when {
            input.standbyBucket < 0 -> "Unknown"
            input.standbyBucket <= BUCKET_EXEMPTED -> "Exempted"
            input.standbyBucket <= BUCKET_ACTIVE -> "Active"
            input.standbyBucket <= BUCKET_WORKING_SET -> "Working set"
            input.standbyBucket <= BUCKET_FREQUENT -> "Frequent"
            input.standbyBucket <= BUCKET_RARE -> "Rare (throttled)"
            else -> "Restricted (deep sleep)"
        }
        val standbyThrottled = input.standbyBucket >= BUCKET_RARE
        val dataSaverBlocking =
            input.restrictBackgroundStatus == ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED

        val warnings = mutableListOf<String>()
        if (!input.ignoringBatteryOptimizations) {
            warnings += "Battery mode is Optimized/Restricted. Set App info -> Battery -> Unrestricted so One UI doesn't suspend background workers."
        }
        if (standbyThrottled) {
            warnings += "App Standby Bucket is $bucketLabel. Add Personal Telemetry to One UI 'Never auto sleeping apps'."
        }
        if (dataSaverBlocking) {
            warnings += "Data Saver is blocking background network access. Allow unrestricted data usage for Personal Telemetry."
        }
        if (input.powerSaveMode) {
            warnings += "Phone Power Saving mode is on, which can defer periodic background jobs."
        }

        val overallOk = input.ignoringBatteryOptimizations && !standbyThrottled && !dataSaverBlocking
        val checklistSummary = when {
            overallOk -> "OK (Unrestricted, $bucketLabel)"
            !input.ignoringBatteryOptimizations -> "Action needed (Battery not Unrestricted)"
            standbyThrottled -> "Action needed (One UI $bucketLabel)"
            else -> "Action needed (Data Saver blocking)"
        }

        return BackgroundHealthReport(
            batteryUnrestricted = input.ignoringBatteryOptimizations,
            standbyBucketLabel = bucketLabel,
            standbyThrottled = standbyThrottled,
            dataSaverBlocking = dataSaverBlocking,
            powerSaveActive = input.powerSaveMode,
            hasNetwork = input.hasNetwork,
            tailscaleVpnActive = input.hasVpnTransport,
            overallOk = overallOk,
            checklistSummary = checklistSummary,
            warnings = warnings,
        )
    }
}

object OneUiHealthChecker {
    fun inspect(context: Context): BackgroundHealthReport {
        val pm = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
        val usm = context.getSystemService(Context.USAGE_STATS_SERVICE) as? UsageStatsManager
        val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager

        val ignoringBattery = pm?.isIgnoringBatteryOptimizations(context.packageName) ?: false
        val powerSave = pm?.isPowerSaveMode ?: false
        val bucket = try {
            usm?.appStandbyBucket ?: -1
        } catch (_: Exception) {
            -1
        }

        val restrictStatus = cm?.restrictBackgroundStatus
            ?: ConnectivityManager.RESTRICT_BACKGROUND_STATUS_DISABLED
        val activeCaps = cm?.activeNetwork?.let { net -> cm.getNetworkCapabilities(net) }
        val hasNetwork = activeCaps != null &&
            (activeCaps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) ||
                activeCaps.hasTransport(NetworkCapabilities.TRANSPORT_VPN))
        val hasVpn = activeCaps?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true

        return BackgroundHealthEvaluator.evaluate(
            BackgroundHealthInput(
                ignoringBatteryOptimizations = ignoringBattery,
                standbyBucket = bucket,
                powerSaveMode = powerSave,
                restrictBackgroundStatus = restrictStatus,
                hasNetwork = hasNetwork,
                hasVpnTransport = hasVpn,
            ),
        )
    }
}

object OneUiSettingsIntents {
    fun requestUnrestrictedBattery(context: Context) {
        val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
            data = Uri.parse("package:${context.packageName}")
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        if (!tryStartActivity(context, intent)) {
            openAppInfoSettings(context)
        }
    }

    fun openAppInfoSettings(context: Context) {
        val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
            data = Uri.fromParts("package", context.packageName, null)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        tryStartActivity(context, intent)
    }

    fun openBatteryOptimizationList(context: Context) {
        val intent = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        if (!tryStartActivity(context, intent)) {
            openAppInfoSettings(context)
        }
    }

    fun openDataSaverSettings(context: Context) {
        val intent = Intent(Settings.ACTION_IGNORE_BACKGROUND_DATA_RESTRICTIONS_SETTINGS).apply {
            data = Uri.fromParts("package", context.packageName, null)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        if (!tryStartActivity(context, intent)) {
            openAppInfoSettings(context)
        }
    }

    fun openTailscaleApp(context: Context): Boolean {
        val launch = context.packageManager.getLaunchIntentForPackage("com.tailscale.ipn")
            ?: return false
        launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return tryStartActivity(context, launch)
    }

    private fun tryStartActivity(context: Context, intent: Intent): Boolean =
        try {
            context.startActivity(intent)
            true
        } catch (_: Exception) {
            false
        }
}
