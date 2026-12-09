package com.personaltelemetry.collector.health

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.util.Log
import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.HealthConnectFeatures
import androidx.health.connect.client.feature.ExperimentalFeatureAvailabilityApi
import androidx.health.connect.client.permission.HealthPermission
import androidx.health.connect.client.records.ActiveCaloriesBurnedRecord
import androidx.health.connect.client.records.DistanceRecord
import androidx.health.connect.client.records.ExerciseSessionRecord
import androidx.health.connect.client.records.SleepSessionRecord
import androidx.health.connect.client.records.StepsRecord
import androidx.health.connect.client.request.AggregateRequest
import androidx.health.connect.client.request.ReadRecordsRequest
import androidx.health.connect.client.time.TimeRangeFilter
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.PrivacyDefaults
import com.personaltelemetry.collector.data.QueueDao
import com.personaltelemetry.collector.data.SettingsStore
import com.personaltelemetry.collector.data.StepBucketStateEntity
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.util.TimeZone

data class HealthConnectStatus(
    val sdkStatus: Int,
    val available: Boolean,
    val updateRequired: Boolean,
    val readStepsGranted: Boolean,
    val backgroundReadSupported: Boolean,
    val backgroundReadGranted: Boolean,
    val grantedPermissions: Set<String> = emptySet(),
) {
    val extendedGrantedCount: Int
        get() = StepsCollector.EXTENDED_HEALTH_PERMISSIONS.count { it in grantedPermissions }

    val checklistSummary: String
        get() = when {
            updateRequired -> "Health Connect update/install needed"
            !available -> "Health Connect unavailable on device"
            readStepsGranted && (!backgroundReadSupported || backgroundReadGranted) ->
                if (extendedGrantedCount > 0) "OK (Steps + $extendedGrantedCount/4 Health + Background)"
                else "OK (Steps + Background)"
            readStepsGranted -> "Partial (Foreground Steps OK; grant Background Read)"
            else -> "Permission needed"
        }
}

data class DayStepSample(
    val dayStartUtcMs: Long,
    val dayObservedEndUtcMs: Long,
    val stepsCount: Long,
    val originPackages: Set<String>,
)

data class StepSnapshotResult(
    val drafts: List<EventDraft>,
    val updatedStates: List<StepBucketStateEntity>,
    val latestStepsSum: Long,
)

sealed interface StepsCollectOutcome {
    data object Unavailable : StepsCollectOutcome
    data object PermissionMissing : StepsCollectOutcome
    data object BackgroundPermissionMissing : StepsCollectOutcome
    data object Paused : StepsCollectOutcome
    data object UpToDate : StepsCollectOutcome
    data class Collected(
        val bucketsQueued: Int,
        val totalSteps: Long,
        val windowStartMs: Long,
        val windowEndMs: Long,
    ) : StepsCollectOutcome
    data class Failed(val reason: String) : StepsCollectOutcome
}

object StepBucketReducer {
    const val INITIAL_LOOKBACK_DAYS = 7L
    const val ROLLING_LOOKBACK_DAYS = 2L
    const val STATE_RETENTION_MS = 14L * 24L * 3_600_000L

    fun localDaysToQuery(hasSyncedBefore: Boolean, today: LocalDate): List<LocalDate> {
        val backDays = if (hasSyncedBefore) ROLLING_LOOKBACK_DAYS else INITIAL_LOOKBACK_DAYS
        val startDay = today.minusDays(backDays - 1L)
        val out = mutableListOf<LocalDate>()
        var cur = startDay
        while (!cur.isAfter(today)) {
            out += cur
            cur = cur.plusDays(1L)
        }
        return out
    }

    fun chooseOriginPackage(origins: Collection<String>): String {
        val sanitized = origins.mapNotNull { raw ->
            val clean = raw.trim()
            if (clean.isEmpty()) null else PrivacyDefaults.sanitizePackage(clean)
        }
        return sanitized.firstOrNull { it == "com.sec.android.app.shealth" }
            ?: sanitized.firstOrNull()
            ?: "health.connect"
    }

    /**
     * Emits idempotent daily step snapshots whenever a day's total changes (upward or downward)
     * instead of accumulating additive deltas that drift on downward Health Connect corrections
     * or app reinstalls.
     */
    fun toDailySnapshotDrafts(
        days: List<DayStepSample>,
        existingByDayStart: Map<Long, StepBucketStateEntity>,
        tzOffsetProvider: (Long) -> Int,
    ): StepSnapshotResult {
        val drafts = mutableListOf<EventDraft>()
        val updatedStates = mutableListOf<StepBucketStateEntity>()
        var latestStepsSum = 0L

        for (day in days) {
            if (day.dayObservedEndUtcMs <= day.dayStartUtcMs) continue

            val prev = existingByDayStart[day.dayStartUtcMs]
            val prevSteps = prev?.emittedSteps
            if (prevSteps == null && day.stepsCount <= 0L) continue
            if (prevSteps != null && day.stepsCount == prevSteps) continue

            val spanStart = day.dayStartUtcMs
            val spanEnd = day.dayObservedEndUtcMs
            val origin = chooseOriginPackage(day.originPackages)
            val meta = buildJsonObject {
                put("origin_package", origin)
                put("granularity", "daily")
            }.toString()

            drafts += EventDraft(
                source = "phone",
                kind = "steps",
                startUtcMs = spanStart,
                endUtcMs = spanEnd,
                tzOffsetSecs = tzOffsetProvider(spanStart),
                value = day.stepsCount.toDouble(),
                metadataJson = meta,
            )

            updatedStates += StepBucketStateEntity(
                bucketStartMs = day.dayStartUtcMs,
                emittedThroughMs = maxOf(spanEnd, prev?.emittedThroughMs ?: 0L),
                emittedSteps = day.stepsCount,
            )
            latestStepsSum += day.stepsCount
        }

        return StepSnapshotResult(
            drafts = drafts,
            updatedStates = updatedStates,
            latestStepsSum = latestStepsSum,
        )
    }
}

data class DayHealthSummary(
    val dayStartUtcMs: Long,
    val dayObservedEndUtcMs: Long,
    val distanceMeters: Double? = null,
    val activeKcal: Double? = null,
    val exerciseMins: Int? = null,
    val exerciseType: String? = null,
    val sleepMins: Int? = null,
    val originPackages: Set<String> = emptySet(),
) {
    fun fingerprint(): String = listOf(
        distanceMeters?.let { kotlin.math.round(it).toLong().toString() } ?: "",
        activeKcal?.let { kotlin.math.round(it).toLong().toString() } ?: "",
        exerciseMins?.toString() ?: "",
        exerciseType.orEmpty(),
        sleepMins?.toString() ?: "",
    ).joinToString("|")
}

data class HealthSummaryDraftResult(
    val drafts: List<EventDraft>,
    val updatedFingerprints: Map<Long, String>,
)

object HealthSummaryReducer {
    fun mapExerciseType(exerciseType: Int): String = when (exerciseType) {
        ExerciseSessionRecord.EXERCISE_TYPE_WALKING -> "walking"
        ExerciseSessionRecord.EXERCISE_TYPE_RUNNING,
        ExerciseSessionRecord.EXERCISE_TYPE_RUNNING_TREADMILL -> "running"
        ExerciseSessionRecord.EXERCISE_TYPE_BIKING,
        ExerciseSessionRecord.EXERCISE_TYPE_BIKING_STATIONARY -> "cycling"
        ExerciseSessionRecord.EXERCISE_TYPE_STRENGTH_TRAINING,
        ExerciseSessionRecord.EXERCISE_TYPE_WEIGHTLIFTING,
        ExerciseSessionRecord.EXERCISE_TYPE_CALISTHENICS -> "strength"
        ExerciseSessionRecord.EXERCISE_TYPE_YOGA -> "yoga"
        ExerciseSessionRecord.EXERCISE_TYPE_SWIMMING_POOL,
        ExerciseSessionRecord.EXERCISE_TYPE_SWIMMING_OPEN_WATER -> "swimming"
        ExerciseSessionRecord.EXERCISE_TYPE_BADMINTON -> "badminton"
        ExerciseSessionRecord.EXERCISE_TYPE_CRICKET -> "cricket"
        else -> "workout"
    }

    fun toDailySummaryDrafts(
        days: List<DayHealthSummary>,
        existingFingerprints: Map<Long, String>,
        tzOffsetProvider: (Long) -> Int,
    ): HealthSummaryDraftResult {
        val drafts = mutableListOf<EventDraft>()
        val updated = existingFingerprints.toMutableMap()

        for (day in days) {
            if (day.dayObservedEndUtcMs <= day.dayStartUtcMs) continue
            val hasAnyMetric = (day.distanceMeters ?: 0.0) > 0.0 ||
                (day.activeKcal ?: 0.0) > 0.0 ||
                (day.exerciseMins ?: 0) > 0 ||
                (day.sleepMins ?: 0) > 0
            if (!hasAnyMetric) continue

            val fp = day.fingerprint()
            if (existingFingerprints[day.dayStartUtcMs] == fp) continue

            val origin = StepBucketReducer.chooseOriginPackage(day.originPackages)
            val meta = buildJsonObject {
                put("origin_package", origin)
                day.distanceMeters?.takeIf { it > 0.0 }?.let {
                    put("distance_m", kotlin.math.round(it * 10.0) / 10.0)
                }
                day.activeKcal?.takeIf { it > 0.0 }?.let {
                    put("active_kcal", kotlin.math.round(it * 10.0) / 10.0)
                }
                day.exerciseMins?.takeIf { it > 0 }?.let { put("exercise_mins", it) }
                day.exerciseType?.takeIf { it.isNotBlank() }?.let { put("exercise_type", it) }
                day.sleepMins?.takeIf { it > 0 }?.let { put("hc_sleep_mins", it) }
            }.toString()

            drafts += EventDraft(
                source = "phone",
                kind = "health_summary",
                startUtcMs = day.dayStartUtcMs,
                endUtcMs = day.dayObservedEndUtcMs,
                tzOffsetSecs = tzOffsetProvider(day.dayStartUtcMs),
                value = day.activeKcal ?: day.distanceMeters ?: day.exerciseMins?.toDouble() ?: day.sleepMins?.toDouble(),
                metadataJson = meta,
            )
            updated[day.dayStartUtcMs] = fp
        }

        return HealthSummaryDraftResult(drafts = drafts, updatedFingerprints = updated)
    }
}

object StepsCollector {
    private const val TAG = "PersonalTelemetry"
    val READ_STEPS_PERMISSION: String = HealthPermission.getReadPermission(StepsRecord::class)
    val READ_DISTANCE_PERMISSION: String = HealthPermission.getReadPermission(DistanceRecord::class)
    val READ_CALORIES_PERMISSION: String = HealthPermission.getReadPermission(ActiveCaloriesBurnedRecord::class)
    val READ_EXERCISE_PERMISSION: String = HealthPermission.getReadPermission(ExerciseSessionRecord::class)
    val READ_SLEEP_PERMISSION: String = HealthPermission.getReadPermission(SleepSessionRecord::class)
    val EXTENDED_HEALTH_PERMISSIONS: Set<String> = setOf(
        READ_DISTANCE_PERMISSION,
        READ_CALORIES_PERMISSION,
        READ_EXERCISE_PERMISSION,
        READ_SLEEP_PERMISSION,
    )
    val READ_BG_PERMISSION: String = HealthPermission.PERMISSION_READ_HEALTH_DATA_IN_BACKGROUND

    private val stepsMutex = Mutex()

    @OptIn(ExperimentalFeatureAvailabilityApi::class)
    suspend fun inspectStatus(context: Context): HealthConnectStatus {
        val sdkStatus = HealthConnectClient.getSdkStatus(context)
        if (sdkStatus != HealthConnectClient.SDK_AVAILABLE) {
            return HealthConnectStatus(
                sdkStatus = sdkStatus,
                available = false,
                updateRequired = sdkStatus == HealthConnectClient.SDK_UNAVAILABLE_PROVIDER_UPDATE_REQUIRED,
                readStepsGranted = false,
                backgroundReadSupported = false,
                backgroundReadGranted = false,
            )
        }

        val client = HealthConnectClient.getOrCreate(context)
        val bgSupported = try {
            client.features.getFeatureStatus(
                HealthConnectFeatures.FEATURE_READ_HEALTH_DATA_IN_BACKGROUND,
            ) == HealthConnectFeatures.FEATURE_STATUS_AVAILABLE
        } catch (_: Exception) {
            false
        }

        val granted = try {
            client.permissionController.getGrantedPermissions()
        } catch (_: Exception) {
            emptySet()
        }

        return HealthConnectStatus(
            sdkStatus = sdkStatus,
            available = true,
            updateRequired = false,
            readStepsGranted = READ_STEPS_PERMISSION in granted,
            backgroundReadSupported = bgSupported,
            backgroundReadGranted = READ_BG_PERMISSION in granted,
            grantedPermissions = granted,
        )
    }

    fun permissionsToRequest(status: HealthConnectStatus): Set<String> = buildSet {
        add(READ_STEPS_PERMISSION)
        addAll(EXTENDED_HEALTH_PERMISSIONS)
        if (status.backgroundReadSupported) {
            add(READ_BG_PERMISSION)
        }
    }

    fun openHealthConnectUpdateOrSettings(context: Context) {
        val settingsIntent = Intent(HealthConnectClient.ACTION_HEALTH_CONNECT_SETTINGS).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            context.startActivity(settingsIntent)
        } catch (_: Exception) {
            val marketIntent = Intent(
                Intent.ACTION_VIEW,
                Uri.parse("market://details?id=com.google.android.apps.healthdata"),
            ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            try {
                context.startActivity(marketIntent)
            } catch (_: Exception) {
            }
        }
    }

    suspend fun collectOnce(
        context: Context,
        dao: QueueDao,
        settings: SettingsStore,
        inBackground: Boolean,
        nowMs: Long = System.currentTimeMillis(),
    ): StepsCollectOutcome = stepsMutex.withLock {
        val state = dao.ensureInitialized(nowMs)
        if (state.isPaused) {
            settings.lastStepsStatus = "Paused by user"
            return StepsCollectOutcome.Paused
        }

        val status = inspectStatus(context)
        if (!status.available) {
            settings.lastStepsStatus = status.checklistSummary
            return StepsCollectOutcome.Unavailable
        }
        if (!status.readStepsGranted) {
            settings.lastStepsStatus = "Steps permission not granted"
            return StepsCollectOutcome.PermissionMissing
        }
        if (inBackground && status.backgroundReadSupported && !status.backgroundReadGranted) {
            settings.lastStepsStatus = "Foreground OK; grant Background Read for worker steps"
            return StepsCollectOutcome.BackgroundPermissionMissing
        }

        val zone = ZoneId.systemDefault()
        val today = Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate()
        val days = StepBucketReducer.localDaysToQuery(
            hasSyncedBefore = settings.lastStepsUtcMs > 0L,
            today = today,
        )
        if (days.isEmpty()) return StepsCollectOutcome.UpToDate

        val windowStartMs = days.first().atStartOfDay(zone).toInstant().toEpochMilli()

        return try {
            val client = HealthConnectClient.getOrCreate(context)
            val samples = mutableListOf<DayStepSample>()

            for (day in days) {
                val dayStartZoned = day.atStartOfDay(zone)
                val dayEndZoned = day.plusDays(1L).atStartOfDay(zone)
                val dayStartMs = dayStartZoned.toInstant().toEpochMilli()
                val dayEndExclusiveMs = dayEndZoned.toInstant().toEpochMilli()
                val observedEndMs = minOf(nowMs, dayEndExclusiveMs)
                if (observedEndMs <= dayStartMs) continue

                // Use full local day bounds [00:00..next 00:00) so Samsung Health day-long records
                // ending at 23:59:59 are always included cleanly.
                val agg = client.aggregate(
                    AggregateRequest(
                        metrics = setOf(StepsRecord.COUNT_TOTAL),
                        timeRangeFilter = TimeRangeFilter.between(
                            dayStartZoned.toLocalDateTime(),
                            dayEndZoned.toLocalDateTime(),
                        ),
                    ),
                )
                var count = agg[StepsRecord.COUNT_TOTAL] ?: 0L
                var origins: Set<String> = agg.dataOrigins.mapTo(LinkedHashSet()) { it.packageName }

                // Fallback: if aggregate returns 0 on a device/provider quirk, inspect raw StepsRecords for the day.
                if (count == 0L) {
                    val raw = client.readRecords(
                        ReadRecordsRequest(
                            recordType = StepsRecord::class,
                            timeRangeFilter = TimeRangeFilter.between(
                                dayStartZoned.toInstant(),
                                dayEndZoned.toInstant(),
                            ),
                            pageSize = 200,
                        ),
                    ).records
                    if (raw.isNotEmpty()) {
                        val maxByOrigin = raw.groupBy { it.metadata.dataOrigin.packageName }
                            .mapValues { (_, recs) -> recs.sumOf { it.count } }
                        count = maxByOrigin.values.maxOrNull() ?: 0L
                        origins = maxByOrigin.keys.toMutableSet()
                        Log.i(
                            TAG,
                            "HealthConnect raw fallback day=$day records=${raw.size} first=[${raw.first().startTime}..${raw.first().endTime}] count=${raw.first().count} origins=$origins",
                        )
                    }
                }

                samples += DayStepSample(
                    dayStartUtcMs = dayStartMs,
                    dayObservedEndUtcMs = observedEndMs,
                    stepsCount = count,
                    originPackages = origins,
                )
            }

            val existing = dao.getStepBucketStates(windowStartMs).associateBy { it.bucketStartMs }
            val snapRes = StepBucketReducer.toDailySnapshotDrafts(
                days = samples,
                existingByDayStart = existing,
                tzOffsetProvider = { utcMs -> TimeZone.getDefault().getOffset(utcMs) / 1000 },
            )

            if (snapRes.drafts.isNotEmpty()) {
                dao.enqueueEvents(snapRes.drafts, nowMs = nowMs)
                dao.upsertStepBucketStates(snapRes.updatedStates)
            }
            dao.pruneStepBucketStatesBefore(nowMs - StepBucketReducer.STATE_RETENTION_MS)

            val healthSummaryCount = collectExtendedHealthSummaries(
                client = client,
                days = days,
                granted = status.grantedPermissions,
                dao = dao,
                settings = settings,
                zone = zone,
                nowMs = nowMs,
            )

            val windowAggSum = samples.sumOf { it.stepsCount }
            val todayTotal = samples.lastOrNull()?.stepsCount ?: 0L
            Log.i(
                TAG,
                "HealthConnect daily steps days=${days.first()}..${days.last()} aggSum=$windowAggSum drafts=${snapRes.drafts.size} healthSummaries=$healthSummaryCount today=$todayTotal",
            )

            settings.lastStepsCursorMs = nowMs
            settings.lastStepsUtcMs = nowMs
            samples.lastOrNull()?.let { todaySample ->
                settings.updateTodaySteps(today.toString(), todaySample.stepsCount)
            }
            settings.lastStepsStatus = when {
                snapRes.drafts.isNotEmpty() ->
                    "Synced $todayTotal steps today (${snapRes.drafts.size} day updates)"
                windowAggSum > 0L ->
                    "Up to date ($windowAggSum steps across last ${days.size}d)"
                else ->
                    "0 steps in Health Connect (${days.first()}..${days.last()})"
            }

            StepsCollectOutcome.Collected(
                bucketsQueued = snapRes.drafts.size,
                totalSteps = todayTotal,
                windowStartMs = windowStartMs,
                windowEndMs = nowMs,
            )
        } catch (se: SecurityException) {
            val msg = "Health Connect permission required: ${se.message ?: "SecurityException"}"
            Log.w(TAG, msg, se)
            settings.lastStepsStatus = msg
            StepsCollectOutcome.Failed(msg)
        } catch (e: Exception) {
            val msg = "Health Connect read error: ${e.message ?: e::class.java.simpleName}"
            Log.w(TAG, msg, e)
            settings.lastStepsStatus = msg
            StepsCollectOutcome.Failed(msg)
        }
    }

    private suspend fun collectExtendedHealthSummaries(
        client: HealthConnectClient,
        days: List<LocalDate>,
        granted: Set<String>,
        dao: QueueDao,
        settings: SettingsStore,
        zone: ZoneId,
        nowMs: Long,
    ): Int {
        val hasDist = READ_DISTANCE_PERMISSION in granted
        val hasCal = READ_CALORIES_PERMISSION in granted
        val hasEx = READ_EXERCISE_PERMISSION in granted
        val hasSleep = READ_SLEEP_PERMISSION in granted
        if (!hasDist && !hasCal && !hasEx && !hasSleep) return 0

        val summaries = mutableListOf<DayHealthSummary>()
        for (day in days) {
            val dayStartZoned = day.atStartOfDay(zone)
            val dayEndZoned = day.plusDays(1L).atStartOfDay(zone)
            val dayStartMs = dayStartZoned.toInstant().toEpochMilli()
            val dayEndExclusiveMs = dayEndZoned.toInstant().toEpochMilli()
            val observedEndMs = minOf(nowMs, dayEndExclusiveMs)
            if (observedEndMs <= dayStartMs) continue

            val origins = LinkedHashSet<String>()
            var distMeters: Double? = null
            var activeKcal: Double? = null
            var exerciseMins: Int? = null
            var exerciseType: String? = null
            var sleepMins: Int? = null

            if (hasDist) {
                try {
                    val agg = client.aggregate(
                        AggregateRequest(
                            metrics = setOf(DistanceRecord.DISTANCE_TOTAL),
                            timeRangeFilter = TimeRangeFilter.between(
                                dayStartZoned.toLocalDateTime(),
                                dayEndZoned.toLocalDateTime(),
                            ),
                        ),
                    )
                    distMeters = agg[DistanceRecord.DISTANCE_TOTAL]?.inMeters
                    agg.dataOrigins.forEach { origins += it.packageName }
                } catch (_: Exception) {
                }
            }

            if (hasCal) {
                try {
                    val agg = client.aggregate(
                        AggregateRequest(
                            metrics = setOf(ActiveCaloriesBurnedRecord.ACTIVE_CALORIES_TOTAL),
                            timeRangeFilter = TimeRangeFilter.between(
                                dayStartZoned.toLocalDateTime(),
                                dayEndZoned.toLocalDateTime(),
                            ),
                        ),
                    )
                    activeKcal = agg[ActiveCaloriesBurnedRecord.ACTIVE_CALORIES_TOTAL]?.inKilocalories
                    agg.dataOrigins.forEach { origins += it.packageName }
                } catch (_: Exception) {
                }
            }

            if (hasEx) {
                try {
                    val recs = client.readRecords(
                        ReadRecordsRequest(
                            recordType = ExerciseSessionRecord::class,
                            timeRangeFilter = TimeRangeFilter.between(
                                dayStartZoned.toInstant(),
                                dayEndZoned.toInstant(),
                            ),
                            pageSize = 50,
                        ),
                    ).records
                    if (recs.isNotEmpty()) {
                        var totalMs = 0L
                        val byType = HashMap<String, Long>()
                        for (r in recs) {
                            val durMs = (r.endTime.toEpochMilli() - r.startTime.toEpochMilli()).coerceAtLeast(0L)
                            totalMs += durMs
                            val label = HealthSummaryReducer.mapExerciseType(r.exerciseType)
                            byType[label] = (byType[label] ?: 0L) + durMs
                            origins += r.metadata.dataOrigin.packageName
                        }
                        exerciseMins = (totalMs / 60_000L).toInt()
                        exerciseType = byType.maxByOrNull { it.value }?.key
                    }
                } catch (_: Exception) {
                }
            }

            if (hasSleep) {
                try {
                    val recs = client.readRecords(
                        ReadRecordsRequest(
                            recordType = SleepSessionRecord::class,
                            timeRangeFilter = TimeRangeFilter.between(
                                dayStartZoned.toInstant(),
                                dayEndZoned.toInstant(),
                            ),
                            pageSize = 20,
                        ),
                    ).records
                    if (recs.isNotEmpty()) {
                        var totalMs = 0L
                        for (r in recs) {
                            val clampedStart = maxOf(r.startTime.toEpochMilli(), dayStartMs)
                            val clampedEnd = minOf(r.endTime.toEpochMilli(), dayEndExclusiveMs)
                            if (clampedEnd > clampedStart) {
                                totalMs += (clampedEnd - clampedStart)
                            }
                            origins += r.metadata.dataOrigin.packageName
                        }
                        sleepMins = (totalMs / 60_000L).toInt()
                    }
                } catch (_: Exception) {
                }
            }

            summaries += DayHealthSummary(
                dayStartUtcMs = dayStartMs,
                dayObservedEndUtcMs = observedEndMs,
                distanceMeters = distMeters,
                activeKcal = activeKcal,
                exerciseMins = exerciseMins,
                exerciseType = exerciseType,
                sleepMins = sleepMins,
                originPackages = origins,
            )
        }

        val existing = settings.getHealthSummaryFingerprints()
        val res = HealthSummaryReducer.toDailySummaryDrafts(
            days = summaries,
            existingFingerprints = existing,
            tzOffsetProvider = { utcMs -> TimeZone.getDefault().getOffset(utcMs) / 1000 },
        )
        if (res.drafts.isNotEmpty()) {
            dao.enqueueEvents(res.drafts, nowMs = nowMs)
            settings.saveHealthSummaryFingerprints(
                entries = res.updatedFingerprints,
                pruneBeforeMs = nowMs - StepBucketReducer.STATE_RETENTION_MS,
            )
        }
        return res.drafts.size
    }
}
