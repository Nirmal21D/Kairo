package com.personaltelemetry.collector.sync

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val action = intent?.action ?: return
        if (action == Intent.ACTION_BOOT_COMPLETED || action == Intent.ACTION_MY_PACKAGE_REPLACED) {
            UsageCollectWorker.schedulePeriodic(context)
            IngestSyncWorker.schedulePeriodic(context)
            UsageCollectWorker.enqueueBootCollect(context)
            IngestSyncWorker.enqueueImmediate(context, trigger = "boot", collectBeforeFlush = false)
        }
    }
}
