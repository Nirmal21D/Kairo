package com.personaltelemetry.collector

import android.app.Application
import android.content.Context
import android.net.ConnectivityManager
import android.util.Base64
import androidx.test.core.app.ApplicationProvider
import com.personaltelemetry.collector.data.SettingsStore
import com.personaltelemetry.collector.data.TokenCipher
import com.personaltelemetry.collector.health.BackgroundHealthEvaluator
import com.personaltelemetry.collector.health.BackgroundHealthInput
import com.personaltelemetry.collector.health.BatteryReading
import com.personaltelemetry.collector.health.BatterySamplePolicy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class OneUiHealthAndReactiveSettingsTest {

    private val testCipher = object : TokenCipher {
        override fun encrypt(plaintext: String): String =
            Base64.encodeToString(plaintext.toByteArray(Charsets.UTF_8), Base64.NO_WRAP)

        override fun decrypt(encoded: String): String =
            String(Base64.decode(encoded, Base64.NO_WRAP), Charsets.UTF_8)
    }

    @Test
    fun backgroundHealthEvaluatorDetectsUnrestrictedVsOneUiThrottling() {
        val healthy = BackgroundHealthEvaluator.evaluate(
            BackgroundHealthInput(
                ignoringBatteryOptimizations = true,
                standbyBucket = BackgroundHealthEvaluator.BUCKET_ACTIVE,
                powerSaveMode = false,
                restrictBackgroundStatus = ConnectivityManager.RESTRICT_BACKGROUND_STATUS_DISABLED,
                hasNetwork = true,
                hasVpnTransport = true,
            ),
        )
        assertTrue(healthy.overallOk)
        assertTrue(healthy.batteryUnrestricted)
        assertFalse(healthy.standbyThrottled)
        assertFalse(healthy.dataSaverBlocking)
        assertTrue(healthy.tailscaleVpnActive)
        assertTrue(healthy.warnings.isEmpty())
        assertTrue(healthy.checklistSummary.startsWith("OK"))

        val optimized = BackgroundHealthEvaluator.evaluate(
            BackgroundHealthInput(
                ignoringBatteryOptimizations = false,
                standbyBucket = BackgroundHealthEvaluator.BUCKET_WORKING_SET,
                powerSaveMode = true,
                restrictBackgroundStatus = ConnectivityManager.RESTRICT_BACKGROUND_STATUS_DISABLED,
                hasNetwork = true,
                hasVpnTransport = false,
            ),
        )
        assertFalse(optimized.overallOk)
        assertFalse(optimized.tailscaleVpnActive)
        assertTrue(optimized.powerSaveActive)
        assertTrue(optimized.warnings.any { it.contains("Unrestricted") })
        assertTrue(optimized.warnings.any { it.contains("Power Saving") })

        val deepSleep = BackgroundHealthEvaluator.evaluate(
            BackgroundHealthInput(
                ignoringBatteryOptimizations = true,
                standbyBucket = BackgroundHealthEvaluator.BUCKET_RESTRICTED,
                powerSaveMode = false,
                restrictBackgroundStatus = ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED,
                hasNetwork = false,
                hasVpnTransport = false,
            ),
        )
        assertFalse(deepSleep.overallOk)
        assertTrue(deepSleep.standbyThrottled)
        assertTrue(deepSleep.dataSaverBlocking)
        assertTrue(deepSleep.warnings.any { it.contains("Never auto sleeping apps") })
        assertTrue(deepSleep.warnings.any { it.contains("Data Saver") })
    }

    @Test
    fun settingsStoreDiagnosticsFlowEmitsUpdatesImmediately() {
        val context: Context = ApplicationProvider.getApplicationContext()
        val settings = SettingsStore(context, testCipher)

        settings.serverUrl = "http://100.75.204.81:8080"
        settings.setDeviceToken("pth_livecheck")
        settings.lastCollectUtcMs = 1_700_000_010_000L
        settings.lastCollectStatus = "Collected 3 events"
        settings.lastSyncUtcMs = 1_700_000_020_000L
        settings.lastSyncStatus = "Uploaded 3 (dup=0, quarantined=0)"

        val snap = settings.diagnosticsFlow.value
        assertEquals("http://100.75.204.81:8080", snap.serverUrl)
        assertTrue(snap.configured)
        assertEquals("Collected 3 events", snap.lastCollectStatus)
        assertEquals(1_700_000_020_000L, snap.lastSyncUtcMs)
        assertEquals("Uploaded 3 (dup=0, quarantined=0)", snap.lastSyncStatus)

        settings.addTodayScreenMs("2026-12-07", 120_000L)
        settings.addTodayScreenMs("2026-12-07", 60_000L)
        settings.updateTodaySteps("2026-12-07", 1450L)
        assertEquals(180_000L, settings.diagnosticsFlow.value.todayScreenMs)
        assertEquals(1450L, settings.diagnosticsFlow.value.todayStepsCount)

        // Day rollover resets prior day counters cleanly.
        settings.updateTodaySteps("2026-12-08", 25L)
        assertEquals(0L, settings.diagnosticsFlow.value.todayScreenMs)
        assertEquals(25L, settings.diagnosticsFlow.value.todayStepsCount)

        settings.addTodayNotifications("2026-12-08", 7L)
        settings.recordBatterySnapshot(84, true, 1_700_000_030_000L)
        assertEquals(7L, settings.diagnosticsFlow.value.todayNotificationsCount)
        assertEquals(84, settings.diagnosticsFlow.value.lastBatteryPct)
        assertTrue(settings.diagnosticsFlow.value.lastBatteryCharging)
    }

    @Test
    fun batterySamplePolicyEmitsOnFirstChargeChangeDeltaOr30MinElapsed() {
        val r = BatteryReading(batteryPct = 80, isCharging = false, chargeSource = "battery")
        assertTrue(BatterySamplePolicy.shouldEmit(r, -1, false, 0L, 10_000L))
        assertFalse(BatterySamplePolicy.shouldEmit(r, 80, false, 10_000L, 60_000L))
        assertFalse(BatterySamplePolicy.shouldEmit(r.copy(batteryPct = 79), 80, false, 10_000L, 60_000L))
        assertTrue(BatterySamplePolicy.shouldEmit(r.copy(batteryPct = 78), 80, false, 10_000L, 60_000L))
        assertTrue(BatterySamplePolicy.shouldEmit(r.copy(isCharging = true, chargeSource = "ac"), 80, false, 10_000L, 60_000L))
        assertTrue(BatterySamplePolicy.shouldEmit(r, 80, false, 10_000L, 10_000L + BatterySamplePolicy.PERIODIC_INTERVAL_MS))
    }
}
