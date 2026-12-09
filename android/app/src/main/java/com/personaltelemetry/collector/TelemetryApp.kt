package com.personaltelemetry.collector

import android.app.Application
import com.personaltelemetry.collector.data.QueueDatabase
import com.personaltelemetry.collector.data.SettingsStore
import com.personaltelemetry.collector.network.IngestClient
import com.personaltelemetry.collector.sync.IngestSyncWorker
import com.personaltelemetry.collector.sync.UsageCollectWorker
import com.personaltelemetry.collector.usage.ScreenStateMonitor

class TelemetryApp : Application() {
    lateinit var queueDb: QueueDatabase
        private set
    val queueDao by lazy { queueDb.queueDao() }
    lateinit var settings: SettingsStore
        private set
    val ingestClient by lazy { IngestClient() }

    override fun onCreate() {
        super.onCreate()
        queueDb = QueueDatabase.build(this)
        settings = SettingsStore(this)
        settings.markConfiguredIfReady()
        ScreenStateMonitor.register(this)
        UsageCollectWorker.schedulePeriodic(this)
        IngestSyncWorker.schedulePeriodic(this)
    }
}
