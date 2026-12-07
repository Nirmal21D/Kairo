package com.personaltelemetry.collector.health

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.QueueDao
import com.personaltelemetry.collector.data.SettingsStore
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.util.TimeZone
import kotlin.math.abs

data class BatteryReading(
    val batteryPct: Int,
    val isCharging: Boolean,
    val chargeSource: String,
)

object BatterySamplePolicy {
    const val PERIODIC_INTERVAL_MS = 30L * 60_000L
    const val MIN_PCT_DELTA = 2

    fun shouldEmit(
        reading: BatteryReading,
        lastPct: Int,
        lastCharging: Boolean,
        lastSampleMs: Long,
        nowMs: Long,
    ): Boolean {
        if (lastPct < 0 || lastSampleMs <= 0L) return true
        if (reading.isCharging != lastCharging) return true
        if (abs(reading.batteryPct - lastPct) >= MIN_PCT_DELTA) return true
        if (nowMs - lastSampleMs >= PERIODIC_INTERVAL_MS) return true
        return false
    }

    fun toDraft(
        reading: BatteryReading,
        nowMs: Long,
        tzOffsetSecs: Int,
    ): EventDraft {
        val meta = buildJsonObject {
            put("battery_pct", reading.batteryPct)
            put("is_charging", reading.isCharging)
            put("charge_source", reading.chargeSource)
        }.toString()
        return EventDraft(
            source = "phone",
            kind = "battery_sample",
            startUtcMs = nowMs,
            endUtcMs = nowMs,
            tzOffsetSecs = tzOffsetSecs,
            value = reading.batteryPct.toDouble(),
            metadataJson = meta,
        )
    }
}

object BatteryCollector {
    fun readCurrent(context: Context): BatteryReading? {
        val intent = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            ?: return null
        val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
        if (level < 0) return null
        val pct = ((level * 100f) / scale.toFloat()).toInt().coerceIn(0, 100)
        val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
        val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, BatteryManager.BATTERY_STATUS_UNKNOWN)
        val isCharging = plugged != 0 ||
            status == BatteryManager.BATTERY_STATUS_CHARGING ||
            status == BatteryManager.BATTERY_STATUS_FULL
        val source = when {
            (plugged and BatteryManager.BATTERY_PLUGGED_AC) != 0 -> "ac"
            (plugged and BatteryManager.BATTERY_PLUGGED_USB) != 0 -> "usb"
            (plugged and BatteryManager.BATTERY_PLUGGED_WIRELESS) != 0 -> "wireless"
            else -> "battery"
        }
        return BatteryReading(
            batteryPct = pct,
            isCharging = isCharging,
            chargeSource = source,
        )
    }

    suspend fun collectIfChanged(
        context: Context,
        dao: QueueDao,
        settings: SettingsStore,
        nowMs: Long = System.currentTimeMillis(),
    ): Boolean {
        val state = dao.ensureInitialized(nowMs)
        if (state.isPaused) return false
        val reading = readCurrent(context) ?: return false
        val shouldEmit = BatterySamplePolicy.shouldEmit(
            reading = reading,
            lastPct = settings.lastBatteryPct,
            lastCharging = settings.lastBatteryCharging,
            lastSampleMs = settings.lastBatterySampleUtcMs,
            nowMs = nowMs,
        )
        if (!shouldEmit) return false

        val tz = TimeZone.getDefault().getOffset(nowMs) / 1000
        dao.enqueueEvents(
            listOf(BatterySamplePolicy.toDraft(reading, nowMs, tz)),
            nowMs = nowMs,
        )
        settings.recordBatterySnapshot(reading.batteryPct, reading.isCharging, nowMs)
        return true
    }
}
