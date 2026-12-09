package com.personaltelemetry.collector.health

import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Build
import android.provider.Settings
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.QueueDao
import com.personaltelemetry.collector.data.SettingsStore
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.util.TimeZone
import kotlin.math.abs
import kotlin.math.roundToInt

data class BatteryReading(
    val batteryPct: Int,
    val isCharging: Boolean,
    val chargeSource: String,
    val dndActive: Boolean? = null,
    val ringerMode: String? = null,
    val brightnessPct: Int? = null,
    val btAudioConnected: Boolean? = null,
    val netTransport: String? = null,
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
            reading.dndActive?.let { put("dnd_active", it) }
            reading.ringerMode?.let { put("ringer_mode", it) }
            reading.brightnessPct?.let { put("brightness_pct", it) }
            reading.btAudioConnected?.let { put("bt_audio_connected", it) }
            reading.netTransport?.let { put("net_transport", it) }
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
            dndActive = readDndActive(context),
            ringerMode = readRingerMode(context),
            brightnessPct = readBrightnessPct(context),
            btAudioConnected = readBtAudioConnected(context),
            netTransport = readNetTransport(context),
        )
    }

    private fun readDndActive(context: Context): Boolean? = try {
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        nm?.let { it.currentInterruptionFilter != NotificationManager.INTERRUPTION_FILTER_ALL }
    } catch (_: Exception) {
        null
    }

    private fun readRingerMode(context: Context): String? = try {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        when (am?.ringerMode) {
            AudioManager.RINGER_MODE_NORMAL -> "normal"
            AudioManager.RINGER_MODE_VIBRATE -> "vibrate"
            AudioManager.RINGER_MODE_SILENT -> "silent"
            else -> null
        }
    } catch (_: Exception) {
        null
    }

    private fun readBrightnessPct(context: Context): Int? = try {
        val raw = Settings.System.getInt(context.contentResolver, Settings.System.SCREEN_BRIGHTNESS)
        ((raw.coerceIn(0, 255) * 100.0) / 255.0).roundToInt().coerceIn(0, 100)
    } catch (_: Exception) {
        null
    }

    private fun readBtAudioConnected(context: Context): Boolean? = try {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        am?.getDevices(AudioManager.GET_DEVICES_OUTPUTS)?.any { dev ->
            when (dev.type) {
                AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
                AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                AudioDeviceInfo.TYPE_HEARING_AID -> true
                else -> Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                    (dev.type == AudioDeviceInfo.TYPE_BLE_HEADSET || dev.type == AudioDeviceInfo.TYPE_BLE_SPEAKER)
            }
        }
    } catch (_: Exception) {
        null
    }

    private fun readNetTransport(context: Context): String? = try {
        val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        val caps = cm?.activeNetwork?.let { cm.getNetworkCapabilities(it) }
        when {
            caps == null -> "offline"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
            else -> "offline"
        }
    } catch (_: Exception) {
        null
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
