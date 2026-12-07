package com.personaltelemetry.collector.sync

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.data.QueueDao
import com.personaltelemetry.collector.data.SettingsStore
import com.personaltelemetry.collector.health.BatteryCollector
import com.personaltelemetry.collector.health.StepsCollector
import com.personaltelemetry.collector.network.IngestClient
import com.personaltelemetry.collector.network.IngestResult
import com.personaltelemetry.collector.usage.UsageCollector
import java.util.concurrent.TimeUnit

sealed interface FlushOutcome {
    data object Idle : FlushOutcome
    data class Uploaded(val accepted: Int, val duplicates: Int, val quarantined: Int) : FlushOutcome
    data class AuthFailed(val reason: String) : FlushOutcome
    data class RetryLater(val reason: String) : FlushOutcome
}

/** Shared batch uploader implementing exact parity with the laptop agent queue protocol. */
object BatchUploader {
    suspend fun flushAll(
        dao: QueueDao,
        client: IngestClient,
        serverUrl: String,
        token: String,
        batchSize: Int = 200,
    ): FlushOutcome {
        val state = dao.ensureInitialized()
        var totalAccepted = 0
        var totalDuplicates = 0
        var totalQuarantined = 0

        while (true) {
            val batch = dao.fetchBatch(batchSize)
            if (batch.isEmpty()) break

            when (val res = client.sendBatch(serverUrl, token, state.epoch, batch)) {
                is IngestResult.Ok -> {
                    res.response.highestConfirmedSeq?.let { confirmed ->
                        dao.deleteConfirmedUpTo(confirmed)
                    }
                    totalAccepted += res.response.accepted
                    totalDuplicates += res.response.duplicates
                }
                is IngestResult.BadRequest400 -> {
                    // Isolate single offending event(s) so HTTP 400 never retries or blocks valid events.
                    for (ev in batch) {
                        when (val singleRes = client.sendBatch(serverUrl, token, state.epoch, listOf(ev))) {
                            is IngestResult.Ok -> {
                                singleRes.response.highestConfirmedSeq?.let { confirmed ->
                                    dao.deleteConfirmedUpTo(confirmed)
                                }
                                totalAccepted += singleRes.response.accepted
                                totalDuplicates += singleRes.response.duplicates
                            }
                            is IngestResult.BadRequest400 -> {
                                dao.quarantineEvent(
                                    event = ev,
                                    httpStatus = 400,
                                    reason = singleRes.reason,
                                    rawJson = client.encodeSingleEventJson(ev),
                                )
                                totalQuarantined += 1
                            }
                            is IngestResult.Unauthorized401 -> return FlushOutcome.AuthFailed(singleRes.reason)
                            is IngestResult.RetryableError -> return FlushOutcome.RetryLater(singleRes.detail)
                        }
                    }
                }
                is IngestResult.Unauthorized401 -> return FlushOutcome.AuthFailed(res.reason)
                is IngestResult.RetryableError -> return FlushOutcome.RetryLater(res.detail)
            }
        }

        return if (totalAccepted == 0 && totalDuplicates == 0 && totalQuarantined == 0) {
            FlushOutcome.Idle
        } else {
            FlushOutcome.Uploaded(totalAccepted, totalDuplicates, totalQuarantined)
        }
    }
}

class IngestSyncWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {

    override suspend fun doWork(): Result {
        val app = applicationContext as TelemetryApp
        val collectFirst = inputData.getBoolean(KEY_COLLECT_BEFORE_FLUSH, true)
        val trigger = inputData.getString(KEY_TRIGGER) ?: "periodic_work"
        if (collectFirst) {
            UsageCollector.collectOnce(
                context = applicationContext,
                dao = app.queueDao,
                settings = app.settings,
                trigger = trigger,
            )
            StepsCollector.collectOnce(
                context = applicationContext,
                dao = app.queueDao,
                settings = app.settings,
                inBackground = true,
            )
            BatteryCollector.collectIfChanged(
                context = applicationContext,
                dao = app.queueDao,
                settings = app.settings,
            )
        }
        return runSync(app.queueDao, app.settings, app.ingestClient)
    }

    companion object {
        const val KEY_TRIGGER = "trigger"
        const val KEY_COLLECT_BEFORE_FLUSH = "collect_before_flush"
        const val PERIODIC_WORK_NAME = "telemetry_periodic_ingest_sync"
        private const val ONE_TIME_WORK_NAME = "telemetry_immediate_ingest_sync"

        suspend fun runSync(
            dao: QueueDao,
            settings: SettingsStore,
            client: IngestClient,
        ): Result {
            if (!settings.isConfigured()) {
                settings.lastSyncStatus = "Waiting for server URL & token"
                return Result.success()
            }
            settings.markConfiguredIfReady()

            return when (val out = BatchUploader.flushAll(dao, client, settings.serverUrl, settings.getDeviceToken())) {
                is FlushOutcome.Idle -> {
                    settings.authErrorWarning = ""
                    settings.lastSyncUtcMs = System.currentTimeMillis()
                    settings.lastSyncStatus = "Idle (queue empty)"
                    Result.success()
                }
                is FlushOutcome.Uploaded -> {
                    settings.authErrorWarning = ""
                    settings.lastSyncUtcMs = System.currentTimeMillis()
                    settings.lastSyncStatus =
                        "Uploaded ${out.accepted} (dup=${out.duplicates}, quarantined=${out.quarantined})"
                    Result.success()
                }
                is FlushOutcome.AuthFailed -> {
                    settings.authErrorWarning = "Device token rejected (401): ${out.reason}"
                    settings.lastSyncStatus = "401 Unauthorized — update token in Settings"
                    // Keep events buffered; fail instead of spinning battery on bad token.
                    Result.failure()
                }
                is FlushOutcome.RetryLater -> {
                    settings.lastSyncStatus = "Queued locally (${out.reason})"
                    Result.retry()
                }
            }
        }

        fun schedulePeriodic(context: Context) {
            val constraints = Constraints.Builder()
                .setRequiredNetworkType(NetworkType.CONNECTED)
                .build()
            val req = PeriodicWorkRequestBuilder<IngestSyncWorker>(15, TimeUnit.MINUTES)
                .setConstraints(constraints)
                .setInputData(
                    workDataOf(
                        KEY_TRIGGER to "periodic_work",
                        KEY_COLLECT_BEFORE_FLUSH to true,
                    ),
                )
                .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                .build()
            WorkManager.getInstance(context).enqueueUniquePeriodicWork(
                PERIODIC_WORK_NAME,
                ExistingPeriodicWorkPolicy.KEEP,
                req,
            )
        }

        fun enqueueImmediate(
            context: Context,
            trigger: String = "manual",
            collectBeforeFlush: Boolean = false,
        ) {
            val constraints = Constraints.Builder()
                .setRequiredNetworkType(NetworkType.CONNECTED)
                .build()
            val req = OneTimeWorkRequestBuilder<IngestSyncWorker>()
                .setConstraints(constraints)
                .setInputData(
                    workDataOf(
                        KEY_TRIGGER to trigger,
                        KEY_COLLECT_BEFORE_FLUSH to collectBeforeFlush,
                    ),
                )
                .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                .build()
            WorkManager.getInstance(context).enqueueUniqueWork(
                ONE_TIME_WORK_NAME,
                ExistingWorkPolicy.REPLACE,
                req,
            )
        }
    }
}
