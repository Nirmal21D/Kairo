package com.personaltelemetry.collector.data

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

interface TokenCipher {
    fun encrypt(plaintext: String): String
    fun decrypt(encoded: String): String
}

/** Hardware/TEE-backed AES-256-GCM cipher using AndroidKeyStore. */
class AndroidKeystoreTokenCipher(
    private val alias: String = "personal_telemetry_token_key",
) : TokenCipher {

    private fun getOrCreateKey(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val existing = ks.getKey(alias, null) as? SecretKey
        if (existing != null) return existing

        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        val spec = KeyGenParameterSpec.Builder(
            alias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        generator.init(spec)
        return generator.generateKey()
    }

    override fun encrypt(plaintext: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateKey())
        val iv = cipher.iv
        val ciphertext = cipher.doFinal(plaintext.toByteArray(Charsets.UTF_8))
        val ivB64 = Base64.encodeToString(iv, Base64.NO_WRAP)
        val ctB64 = Base64.encodeToString(ciphertext, Base64.NO_WRAP)
        return "$ivB64:$ctB64"
    }

    override fun decrypt(encoded: String): String {
        val parts = encoded.split(':', limit = 2)
        if (parts.size != 2) return ""
        val iv = Base64.decode(parts[0], Base64.NO_WRAP)
        val ciphertext = Base64.decode(parts[1], Base64.NO_WRAP)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(128, iv))
        return String(cipher.doFinal(ciphertext), Charsets.UTF_8)
    }
}

data class SettingsDiagnosticsSnapshot(
    val serverUrl: String,
    val configured: Boolean,
    val hasCompletedAppReview: Boolean,
    val firstConfiguredUtcMs: Long,
    val lastCollectUtcMs: Long,
    val lastCollectStatus: String,
    val lastSyncUtcMs: Long,
    val lastSyncStatus: String,
    val authErrorWarning: String,
    val earliestRetentionMs: Long,
    val lastStepsCursorMs: Long,
    val lastStepsUtcMs: Long,
    val lastStepsStatus: String,
    val todayStatsDate: String,
    val todayScreenMs: Long,
    val todayStepsCount: Long,
    val todayNotificationsCount: Long,
    val lastBatteryPct: Int,
    val lastBatteryCharging: Boolean,
    val lastBatterySampleUtcMs: Long,
) {
    fun observedRetentionHours(nowMs: Long = System.currentTimeMillis()): Double? {
        if (earliestRetentionMs <= 0L || nowMs <= earliestRetentionMs) return null
        return (nowMs - earliestRetentionMs) / 3_600_000.0
    }

    fun staleSyncAgeHours(nowMs: Long = System.currentTimeMillis()): Long? {
        if (!configured) return null
        val ref = when {
            lastSyncUtcMs > 0L -> lastSyncUtcMs
            firstConfiguredUtcMs > 0L -> firstConfiguredUtcMs
            else -> return null
        }
        val ageMs = nowMs - ref
        return if (ageMs > SettingsStore.STALE_SYNC_THRESHOLD_MS) ageMs / 3_600_000L else null
    }
}

/** Private configuration & secret store backed by SharedPreferences + AndroidKeyStore AES-GCM. */
class SettingsStore(
    context: Context,
    private val cipher: TokenCipher = AndroidKeystoreTokenCipher(),
) {
    private val prefs = context.getSharedPreferences("telemetry_collector_prefs", Context.MODE_PRIVATE)
    private val _diagnosticsFlow = MutableStateFlow(readSnapshot())
    val diagnosticsFlow: StateFlow<SettingsDiagnosticsSnapshot> = _diagnosticsFlow.asStateFlow()

    var serverUrl: String
        get() = prefs.getString(KEY_SERVER_URL, "")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_SERVER_URL, value.trim().trimEnd('/')).apply()
            emitSnapshot()
        }

    fun getDeviceToken(): String {
        val enc = prefs.getString(KEY_ENC_TOKEN, null) ?: return ""
        return try {
            cipher.decrypt(enc).trim()
        } catch (_: Exception) {
            ""
        }
    }

    fun setDeviceToken(token: String) {
        val trimmed = token.trim()
        if (trimmed.isEmpty()) {
            prefs.edit().remove(KEY_ENC_TOKEN).apply()
        } else {
            prefs.edit().putString(KEY_ENC_TOKEN, cipher.encrypt(trimmed)).apply()
        }
        emitSnapshot()
    }

    var lastSyncUtcMs: Long
        get() = prefs.getLong(KEY_LAST_SYNC_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_LAST_SYNC_MS, value).apply()
            emitSnapshot()
        }

    var lastSyncStatus: String
        get() = prefs.getString(KEY_LAST_SYNC_STATUS, "Never synced")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_LAST_SYNC_STATUS, value).apply()
            emitSnapshot()
        }

    var authErrorWarning: String
        get() = prefs.getString(KEY_AUTH_WARNING, "")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_AUTH_WARNING, value).apply()
            emitSnapshot()
        }

    var hasCompletedAppReview: Boolean
        get() = prefs.getBoolean(KEY_APP_REVIEW_DONE, false)
        set(value) {
            prefs.edit().putBoolean(KEY_APP_REVIEW_DONE, value).apply()
            emitSnapshot()
        }

    var firstConfiguredUtcMs: Long
        get() = prefs.getLong(KEY_FIRST_CONFIGURED_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_FIRST_CONFIGURED_MS, value).apply()
            emitSnapshot()
        }

    var lastCollectUtcMs: Long
        get() = prefs.getLong(KEY_LAST_COLLECT_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_LAST_COLLECT_MS, value).apply()
            emitSnapshot()
        }

    var lastCollectStatus: String
        get() = prefs.getString(KEY_LAST_COLLECT_STATUS, "Not yet collected")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_LAST_COLLECT_STATUS, value).apply()
            emitSnapshot()
        }

    var earliestRetentionMs: Long
        get() = prefs.getLong(KEY_EARLIEST_RETENTION_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_EARLIEST_RETENTION_MS, value).apply()
            emitSnapshot()
        }

    var lastStepsCursorMs: Long
        get() = prefs.getLong(KEY_LAST_STEPS_CURSOR_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_LAST_STEPS_CURSOR_MS, value).apply()
            emitSnapshot()
        }

    var lastStepsUtcMs: Long
        get() = prefs.getLong(KEY_LAST_STEPS_UTC_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_LAST_STEPS_UTC_MS, value).apply()
            emitSnapshot()
        }

    var lastStepsStatus: String
        get() = prefs.getString(KEY_LAST_STEPS_STATUS, "Not yet synced")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_LAST_STEPS_STATUS, value).apply()
            emitSnapshot()
        }

    var todayStatsDate: String
        get() = prefs.getString(KEY_TODAY_STATS_DATE, "")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_TODAY_STATS_DATE, value).apply()
            emitSnapshot()
        }

    var todayScreenMs: Long
        get() = prefs.getLong(KEY_TODAY_SCREEN_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_TODAY_SCREEN_MS, value).apply()
            emitSnapshot()
        }

    var todayStepsCount: Long
        get() = prefs.getLong(KEY_TODAY_STEPS_COUNT, 0L)
        set(value) {
            prefs.edit().putLong(KEY_TODAY_STEPS_COUNT, value).apply()
            emitSnapshot()
        }

    var todayNotificationsCount: Long
        get() = prefs.getLong(KEY_TODAY_NOTIFS_COUNT, 0L)
        set(value) {
            prefs.edit().putLong(KEY_TODAY_NOTIFS_COUNT, value).apply()
            emitSnapshot()
        }

    var lastBatteryPct: Int
        get() = prefs.getInt(KEY_LAST_BATTERY_PCT, -1)
        set(value) {
            prefs.edit().putInt(KEY_LAST_BATTERY_PCT, value).apply()
            emitSnapshot()
        }

    var lastBatteryCharging: Boolean
        get() = prefs.getBoolean(KEY_LAST_BATTERY_CHARGING, false)
        set(value) {
            prefs.edit().putBoolean(KEY_LAST_BATTERY_CHARGING, value).apply()
            emitSnapshot()
        }

    var lastBatterySampleUtcMs: Long
        get() = prefs.getLong(KEY_LAST_BATTERY_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_LAST_BATTERY_MS, value).apply()
            emitSnapshot()
        }

    fun addTodayScreenMs(dateKey: String, deltaMs: Long) {
        if (deltaMs <= 0L) return
        val existingDate = prefs.getString(KEY_TODAY_STATS_DATE, "")?.trim().orEmpty()
        val nextTotal = if (existingDate == dateKey) {
            prefs.getLong(KEY_TODAY_SCREEN_MS, 0L) + deltaMs
        } else {
            deltaMs
        }
        prefs.edit()
            .putString(KEY_TODAY_STATS_DATE, dateKey)
            .putLong(KEY_TODAY_SCREEN_MS, nextTotal)
            .apply {
                if (existingDate != dateKey) {
                    putLong(KEY_TODAY_STEPS_COUNT, 0L)
                    putLong(KEY_TODAY_NOTIFS_COUNT, 0L)
                }
            }
            .apply()
        emitSnapshot()
    }

    fun addTodayNotifications(dateKey: String, deltaCount: Long) {
        if (deltaCount <= 0L) return
        val existingDate = prefs.getString(KEY_TODAY_STATS_DATE, "")?.trim().orEmpty()
        val nextTotal = if (existingDate == dateKey) {
            prefs.getLong(KEY_TODAY_NOTIFS_COUNT, 0L) + deltaCount
        } else {
            deltaCount
        }
        prefs.edit()
            .putString(KEY_TODAY_STATS_DATE, dateKey)
            .putLong(KEY_TODAY_NOTIFS_COUNT, nextTotal)
            .apply {
                if (existingDate != dateKey) {
                    putLong(KEY_TODAY_SCREEN_MS, 0L)
                    putLong(KEY_TODAY_STEPS_COUNT, 0L)
                }
            }
            .apply()
        emitSnapshot()
    }

    fun updateTodaySteps(dateKey: String, stepsTotal: Long) {
        val existingDate = prefs.getString(KEY_TODAY_STATS_DATE, "")?.trim().orEmpty()
        val editor = prefs.edit()
            .putString(KEY_TODAY_STATS_DATE, dateKey)
            .putLong(KEY_TODAY_STEPS_COUNT, stepsTotal.coerceAtLeast(0L))
        if (existingDate != dateKey) {
            editor.putLong(KEY_TODAY_SCREEN_MS, 0L)
            editor.putLong(KEY_TODAY_NOTIFS_COUNT, 0L)
        }
        editor.apply()
        emitSnapshot()
    }

    fun recordBatterySnapshot(pct: Int, charging: Boolean, recordedMs: Long) {
        prefs.edit()
            .putInt(KEY_LAST_BATTERY_PCT, pct)
            .putBoolean(KEY_LAST_BATTERY_CHARGING, charging)
            .putLong(KEY_LAST_BATTERY_MS, recordedMs)
            .apply()
        emitSnapshot()
    }

    fun recordObservedUsageTimestamp(tsMs: Long) {
        if (tsMs <= 0L) return
        val existing = earliestRetentionMs
        if (existing <= 0L || tsMs < existing) {
            earliestRetentionMs = tsMs
        }
    }

    fun recordScreenTransition(timestampMs: Long, eventType: Int) {
        if (timestampMs <= 0L) return
        synchronized(screenBufferLock) {
            val entries = decodeScreenTransitions(prefs.getString(KEY_SCREEN_TRANSITIONS, null))
                .toMutableList()
            val last = entries.lastOrNull()
            if (last != null && last.second == eventType && kotlin.math.abs(timestampMs - last.first) < 500L) {
                return
            }
            entries += (timestampMs to eventType)
            val trimmed = if (entries.size > MAX_SCREEN_TRANSITIONS) {
                entries.takeLast(MAX_SCREEN_TRANSITIONS)
            } else {
                entries
            }
            prefs.edit().putString(KEY_SCREEN_TRANSITIONS, encodeScreenTransitions(trimmed)).apply()
        }
    }

    fun drainScreenTransitions(windowStartMs: Long, windowEndMs: Long): List<Pair<Long, Int>> {
        synchronized(screenBufferLock) {
            val entries = decodeScreenTransitions(prefs.getString(KEY_SCREEN_TRANSITIONS, null))
            if (entries.isEmpty()) return emptyList()
            val inWindow = entries.filter { (ts, _) -> ts in windowStartMs..windowEndMs }
            val remaining = entries.filter { (ts, _) -> ts > windowEndMs }
            prefs.edit().putString(KEY_SCREEN_TRANSITIONS, encodeScreenTransitions(remaining)).apply()
            return inWindow
        }
    }

    fun observedRetentionHours(nowMs: Long = System.currentTimeMillis()): Double? =
        readSnapshot().observedRetentionHours(nowMs)

    fun staleSyncAgeHours(nowMs: Long = System.currentTimeMillis()): Long? =
        readSnapshot().staleSyncAgeHours(nowMs)

    fun isStaleSync(nowMs: Long = System.currentTimeMillis()): Boolean = staleSyncAgeHours(nowMs) != null

    fun getHealthSummaryFingerprints(): Map<Long, String> = synchronized(healthSummaryLock) {
        decodeHealthFingerprints(prefs.getString(KEY_HEALTH_SUMMARY_FINGERPRINTS, null))
    }

    fun saveHealthSummaryFingerprints(entries: Map<Long, String>, pruneBeforeMs: Long) {
        synchronized(healthSummaryLock) {
            val pruned = entries
                .filterKeys { it >= pruneBeforeMs }
                .toSortedMap()
            prefs.edit()
                .putString(KEY_HEALTH_SUMMARY_FINGERPRINTS, encodeHealthFingerprints(pruned))
                .apply()
        }
    }

    fun markConfiguredIfReady(nowMs: Long = System.currentTimeMillis()) {
        if (isConfigured() && firstConfiguredUtcMs <= 0L) {
            firstConfiguredUtcMs = nowMs
        }
    }

    fun isConfigured(): Boolean = serverUrl.isNotEmpty() && getDeviceToken().isNotEmpty()

    private fun readSnapshot(): SettingsDiagnosticsSnapshot =
        SettingsDiagnosticsSnapshot(
            serverUrl = serverUrl,
            configured = isConfigured(),
            hasCompletedAppReview = hasCompletedAppReview,
            firstConfiguredUtcMs = firstConfiguredUtcMs,
            lastCollectUtcMs = lastCollectUtcMs,
            lastCollectStatus = lastCollectStatus,
            lastSyncUtcMs = lastSyncUtcMs,
            lastSyncStatus = lastSyncStatus,
            authErrorWarning = authErrorWarning,
            earliestRetentionMs = earliestRetentionMs,
            lastStepsCursorMs = lastStepsCursorMs,
            lastStepsUtcMs = lastStepsUtcMs,
            lastStepsStatus = lastStepsStatus,
            todayStatsDate = todayStatsDate,
            todayScreenMs = todayScreenMs,
            todayStepsCount = todayStepsCount,
            todayNotificationsCount = todayNotificationsCount,
            lastBatteryPct = lastBatteryPct,
            lastBatteryCharging = lastBatteryCharging,
            lastBatterySampleUtcMs = lastBatterySampleUtcMs,
        )

    private fun emitSnapshot() {
        _diagnosticsFlow.value = readSnapshot()
    }

    companion object {
        const val STALE_SYNC_THRESHOLD_MS = 12L * 3600L * 1000L
        private const val KEY_SERVER_URL = "server_url"
        private const val KEY_ENC_TOKEN = "enc_device_token"
        private const val KEY_LAST_SYNC_MS = "last_sync_utc_ms"
        private const val KEY_LAST_SYNC_STATUS = "last_sync_status"
        private const val KEY_AUTH_WARNING = "auth_error_warning"
        private const val KEY_APP_REVIEW_DONE = "app_review_completed"
        private const val KEY_FIRST_CONFIGURED_MS = "first_configured_utc_ms"
        private const val KEY_LAST_COLLECT_MS = "last_collect_utc_ms"
        private const val KEY_LAST_COLLECT_STATUS = "last_collect_status"
        private const val KEY_EARLIEST_RETENTION_MS = "earliest_retention_ms"
        private const val KEY_LAST_STEPS_CURSOR_MS = "last_steps_cursor_ms"
        private const val KEY_LAST_STEPS_UTC_MS = "last_steps_utc_ms"
        private const val KEY_LAST_STEPS_STATUS = "last_steps_status"
        private const val KEY_TODAY_STATS_DATE = "today_stats_date"
        private const val KEY_TODAY_SCREEN_MS = "today_screen_ms"
        private const val KEY_TODAY_STEPS_COUNT = "today_steps_count"
        private const val KEY_TODAY_NOTIFS_COUNT = "today_notifs_count"
        private const val KEY_LAST_BATTERY_PCT = "last_battery_pct"
        private const val KEY_LAST_BATTERY_CHARGING = "last_battery_charging"
        private const val KEY_LAST_BATTERY_MS = "last_battery_utc_ms"
        private const val KEY_SCREEN_TRANSITIONS = "buffered_screen_transitions"
        private const val KEY_HEALTH_SUMMARY_FINGERPRINTS = "health_summary_fingerprints"
        private const val MAX_SCREEN_TRANSITIONS = 64
        private val screenBufferLock = Any()
        private val healthSummaryLock = Any()

        private fun decodeHealthFingerprints(raw: String?): Map<Long, String> {
            if (raw.isNullOrBlank()) return emptyMap()
            val out = linkedMapOf<Long, String>()
            for (part in raw.split(';')) {
                val pieces = part.split('=', limit = 2)
                if (pieces.size != 2) continue
                val dayMs = pieces[0].toLongOrNull() ?: continue
                if (pieces[1].isNotBlank()) out[dayMs] = pieces[1]
            }
            return out
        }

        private fun encodeHealthFingerprints(entries: Map<Long, String>): String =
            entries.entries.joinToString(";") { (k, v) -> "$k=$v" }

        private fun decodeScreenTransitions(raw: String?): List<Pair<Long, Int>> {
            if (raw.isNullOrBlank()) return emptyList()
            return raw.split(';')
                .mapNotNull { part ->
                    val pieces = part.split(':', limit = 2)
                    if (pieces.size != 2) return@mapNotNull null
                    val ts = pieces[0].toLongOrNull() ?: return@mapNotNull null
                    val evType = pieces[1].toIntOrNull() ?: return@mapNotNull null
                    ts to evType
                }
        }

        private fun encodeScreenTransitions(entries: List<Pair<Long, Int>>): String =
            entries.joinToString(";") { (ts, evType) -> "$ts:$evType" }
    }
}
