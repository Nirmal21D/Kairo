package com.personaltelemetry.collector.usage

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Build
import com.personaltelemetry.collector.TelemetryApp
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Dynamic process-lifetime listener recording `ACTION_SCREEN_OFF`, `ACTION_SCREEN_ON`,
 * and `ACTION_USER_PRESENT` into `SettingsStore` as a fallback when Samsung/One UI
 * `UsageStatsManager` omits `SCREEN_NON_INTERACTIVE` / `SCREEN_INTERACTIVE` events.
 */
object ScreenStateMonitor {
    private val registered = AtomicBoolean(false)

    fun register(app: TelemetryApp) {
        if (!registered.compareAndSet(false, true)) return
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_USER_PRESENT)
        }
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                val ts = System.currentTimeMillis()
                val eventType = when (intent?.action) {
                    Intent.ACTION_SCREEN_OFF -> UsageEventTypes.SCREEN_NON_INTERACTIVE
                    Intent.ACTION_SCREEN_ON -> UsageEventTypes.SCREEN_INTERACTIVE
                    Intent.ACTION_USER_PRESENT -> UsageEventTypes.KEYGUARD_HIDDEN
                    else -> return
                }
                app.settings.recordScreenTransition(ts, eventType)
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            app.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("DEPRECATION")
            app.registerReceiver(receiver, filter)
        }
    }
}
