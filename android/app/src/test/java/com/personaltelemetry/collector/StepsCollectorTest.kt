package com.personaltelemetry.collector

import android.app.Application
import androidx.health.connect.client.HealthConnectClient
import com.personaltelemetry.collector.health.DayStepSample
import com.personaltelemetry.collector.health.HealthConnectStatus
import com.personaltelemetry.collector.health.StepBucketReducer
import com.personaltelemetry.collector.health.StepsCollector
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.LocalDate

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class StepsCollectorTest {

    @Test
    fun localDaysToQueryCovers7DaysOnFirstSyncThen2DaysRolling() {
        val today = LocalDate.of(2026, 12, 7)
        val firstDays = StepBucketReducer.localDaysToQuery(hasSyncedBefore = false, today = today)
        assertEquals(7, firstDays.size)
        assertEquals(LocalDate.of(2026, 12, 1), firstDays.first())
        assertEquals(today, firstDays.last())

        val rollingDays = StepBucketReducer.localDaysToQuery(hasSyncedBefore = true, today = today)
        assertEquals(2, rollingDays.size)
        assertEquals(LocalDate.of(2026, 12, 6), rollingDays.first())
        assertEquals(today, rollingDays.last())
    }

    @Test
    fun dailySnapshotReducerIsIdempotentAcrossIntradayUpwardDownwardAndReinstallUpdates() {
        val dayStart = 1_796_581_800_000L // e.g. 00:00 IST
        val t1 = dayStart + 3_600_000L
        val t2 = dayStart + 7_200_000L
        val t3 = dayStart + 10_800_000L

        // Initial check at t1 sees 300 steps for today.
        val r1 = StepBucketReducer.toDailySnapshotDrafts(
            days = listOf(DayStepSample(dayStart, t1, 300L, setOf("com.sec.android.app.shealth"))),
            existingByDayStart = emptyMap(),
            tzOffsetProvider = { 19800 },
        )
        assertEquals(1, r1.drafts.size)
        assertEquals(300.0, r1.drafts[0].value!!, 0.01)
        assertEquals(dayStart, r1.drafts[0].startUtcMs)
        assertEquals(t1, r1.drafts[0].endUtcMs)
        val m1 = Json.parseToJsonElement(r1.drafts[0].metadataJson).jsonObject
        assertEquals("com.sec.android.app.shealth", m1["origin_package"]!!.jsonPrimitive.content)
        assertEquals("daily", m1["granularity"]!!.jsonPrimitive.content)

        // Later check at t2: Samsung Health updated today's record 300 -> 510 -> emits daily snapshot 510.
        val existing1 = r1.updatedStates.associateBy { it.bucketStartMs }
        val r2 = StepBucketReducer.toDailySnapshotDrafts(
            days = listOf(DayStepSample(dayStart, t2, 510L, setOf("odd/origin", "com.sec.android.app.shealth"))),
            existingByDayStart = existing1,
            tzOffsetProvider = { 19800 },
        )
        assertEquals(1, r2.drafts.size)
        assertEquals(510.0, r2.drafts[0].value!!, 0.01)
        assertEquals(dayStart, r2.drafts[0].startUtcMs)
        assertEquals(t2, r2.drafts[0].endUtcMs)

        // Repeat check with unchanged 510 -> 0 new drafts (no network/DB chatter).
        val existing2 = r2.updatedStates.associateBy { it.bucketStartMs }
        val r3 = StepBucketReducer.toDailySnapshotDrafts(
            days = listOf(DayStepSample(dayStart, t2 + 60_000L, 510L, setOf("odd/origin"))),
            existingByDayStart = existing2,
            tzOffsetProvider = { 19800 },
        )
        assertEquals(0, r3.drafts.size)

        // Downward Health Connect adjustment at t3 (510 -> 480) -> emits authoritative snapshot 480.
        val r4 = StepBucketReducer.toDailySnapshotDrafts(
            days = listOf(DayStepSample(dayStart, t3, 480L, setOf("com.sec.android.app.shealth"))),
            existingByDayStart = existing2,
            tzOffsetProvider = { 19800 },
        )
        assertEquals(1, r4.drafts.size)
        assertEquals(480.0, r4.drafts[0].value!!, 0.01)
        assertEquals(dayStart, r4.drafts[0].startUtcMs)
        assertEquals(t3, r4.drafts[0].endUtcMs)
    }

    @Test
    fun healthConnectStatusAndPermissionRequestsReflectBackgroundSupport() {
        val partial = HealthConnectStatus(
            sdkStatus = HealthConnectClient.SDK_AVAILABLE,
            available = true,
            updateRequired = false,
            readStepsGranted = true,
            backgroundReadSupported = true,
            backgroundReadGranted = false,
        )
        assertTrue(partial.checklistSummary.contains("Partial"))
        val perms = StepsCollector.permissionsToRequest(partial)
        assertTrue(StepsCollector.READ_STEPS_PERMISSION in perms)
        assertTrue(StepsCollector.READ_BG_PERMISSION in perms)

        val full = partial.copy(backgroundReadGranted = true)
        assertTrue(full.checklistSummary.startsWith("OK"))
    }
}
