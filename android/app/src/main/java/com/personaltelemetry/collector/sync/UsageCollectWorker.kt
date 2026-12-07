package com.personaltelemetry.collector.sync

import android.content.Context
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.health.BatteryCollector
import com.personaltelemetry.collector.health.StepsCollectOutcome
import com.personaltelemetry.collector.health.StepsCollector
import com.personaltelemetry.collector.usage.CollectOutcome
import com.personaltelemetry.collector.usage.UsageCollector
import java.util.concurrent.TimeUnit

/**
 * Offline-safe local collector worker: queries `UsageStatsManager` even without network
 * so One UI cannot evict older buffered UsageEvents while Tailscale is off.
 */
class UsageCollectWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {

    override suspend fun doWork(): Result {
        val app = applicationContext as TelemetryApp
        val trigger = inputData.getString(KEY_TRIGGER) ?: "periodic_work"
        val outcome = UsageCollector.collectOnce(
            context = applicationContext,
            dao = app.queueDao,
            settings = app.settings,
            trigger = trigger,
        )
        val stepsOutcome = StepsCollector.collectOnce(
            context = applicationContext,
            dao = app.queueDao,
            settings = app.settings,
            inBackground = true,
        )
        val batteryQueued = BatteryCollector.collectIfChanged(
            context = applicationContext,
            dao = app.queueDao,
            settings = app.settings,
        )
        val queuedUsage = outcome is CollectOutcome.Collected && outcome.eventsQueued > 0
        val queuedSteps = stepsOutcome is StepsCollectOutcome.Collected && stepsOutcome.bucketsQueued > 0
        if (queuedUsage || queuedSteps || batteryQueued) {
            IngestSyncWorker.enqueueImmediate(
                applicationContext,
                trigger = trigger,
                collectBeforeFlush = false,
            )
        }
        return Result.success()
    }

    companion object {
        const val KEY_TRIGGER = "trigger"
        const val PERIODIC_COLLECT_WORK_NAME = "telemetry_periodic_usage_collect"
        private const val BOOT_COLLECT_WORK_NAME = "telemetry_boot_usage_collect"

        fun schedulePeriodic(context: Context) {
            val req = PeriodicWorkRequestBuilder<UsageCollectWorker>(4, TimeUnit.HOURS)
                .setInputData(workDataOf(KEY_TRIGGER to "periodic_work"))
                .build()
            WorkManager.getInstance(context).enqueueUniquePeriodicWork(
                PERIODIC_COLLECT_WORK_NAME,
                ExistingPeriodicWorkPolicy.KEEP,
                req,
            )
        }

        fun enqueueBootCollect(context: Context) {
            val req = OneTimeWorkRequestBuilder<UsageCollectWorker>()
                .setInputData(workDataOf(KEY_TRIGGER to "boot"))
                .build()
            WorkManager.getInstance(context).enqueueUniqueWork(
                BOOT_COLLECT_WORK_NAME,
                ExistingWorkPolicy.REPLACE,
                req,
            )
        }
    }
}
