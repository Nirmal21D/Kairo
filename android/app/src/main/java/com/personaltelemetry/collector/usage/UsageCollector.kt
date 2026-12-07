package com.personaltelemetry.collector.usage

import android.app.usage.UsageEvents
import android.app.usage.UsageStatsManager
import android.content.Context
import com.personaltelemetry.collector.data.AppPrivacyRuleEntity
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.InstalledAppsScanner
import com.personaltelemetry.collector.data.PrivacyDefaults
import com.personaltelemetry.collector.data.PrivacyMode
import com.personaltelemetry.collector.data.QueueDao
import com.personaltelemetry.collector.data.SettingsStore
import com.personaltelemetry.collector.data.UlidGenerator
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.util.TimeZone

sealed interface CollectOutcome {
    data object PermissionMissing : CollectOutcome
    data object Paused : CollectOutcome
    data object NoWindow : CollectOutcome
    data class Collected(
        val eventsQueued: Int,
        val sessionsEmitted: Int,
        val windowStartMs: Long,
        val windowEndMs: Long,
    ) : CollectOutcome
}

object UsageCollector {
    private const val MAX_LOOKBACK_MS = 7L * 24L * 3600L * 1000L
    private const val RETENTION_PROBE_LOOKBACK_MS = 14L * 24L * 3600L * 1000L
    private const val STALE_ACTIVE_RESET_MS = 12L * 3600L * 1000L

    private val collectMutex = Mutex()

    suspend fun refreshInstalledAppsAndRules(
        context: Context,
        dao: QueueDao,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        val scanned = InstalledAppsScanner.scanLaunchableApps(context)
        dao.syncDiscoveredApps(scanned, nowMs)
    }

    suspend fun collectOnce(
        context: Context,
        dao: QueueDao,
        settings: SettingsStore,
        trigger: String,
        nowMs: Long = System.currentTimeMillis(),
    ): CollectOutcome = collectMutex.withLock {
        val state = dao.ensureInitialized(nowMs)
        if (state.isPaused) {
            settings.lastCollectStatus = "Paused by user"
            return CollectOutcome.Paused
        }
        if (!UsagePermissionHelper.hasUsageAccess(context)) {
            settings.lastCollectStatus = "Usage Access permission not granted"
            return CollectOutcome.PermissionMissing
        }

        val usm = context.getSystemService(Context.USAGE_STATS_SERVICE) as? UsageStatsManager
            ?: return CollectOutcome.PermissionMissing

        // Sync installed app list lazily if empty so newly installed apps obey defaults.
        val existingRules = dao.getAllPrivacyRules()
        if (existingRules.isEmpty()) {
            val scanned = InstalledAppsScanner.scanLaunchableApps(context)
            dao.syncDiscoveredApps(scanned, nowMs)
        }
        val ruleMap = dao.getAllPrivacyRules().associateBy { it.packageName }

        // Probe device retention once if not recorded yet (reads only timestamp of oldest buffered event).
        if (settings.earliestRetentionMs <= 0L) {
            probeEarliestBufferedTimestamp(usm, nowMs)?.let { ts ->
                settings.recordObservedUsageTimestamp(ts)
            }
        }

        val clampedStart = maxOf(0L, nowMs - MAX_LOOKBACK_MS)
        val rawCursor = state.lastUsageCursorMs
        val windowStartMs = if (rawCursor <= 0L || rawCursor < clampedStart) clampedStart else rawCursor
        val windowEndMs = nowMs
        if (windowEndMs <= windowStartMs) {
            return CollectOutcome.NoWindow
        }

        // Guard against stale carried session if cursor was missing/reset or exceeded 12h without query.
        val carryState = if (rawCursor < clampedStart || (windowEndMs - windowStartMs) > STALE_ACTIVE_RESET_MS) {
            ReducerCarryState(lastScreenState = state.lastScreenState)
        } else {
            ReducerCarryState(
                activePackage = state.activePackage,
                activeAppLabel = state.activeAppLabel,
                activeStartMs = state.activeStartMs,
                activeSessionId = state.activeSessionId,
                lastScreenState = state.lastScreenState,
            )
        }

        val rawEvents = queryRawEvents(usm, windowStartMs, windowEndMs)
        if (rawEvents.isNotEmpty()) {
            settings.recordObservedUsageTimestamp(rawEvents.minOf { it.timestampMs })
        }

        val labelCache = HashMap<String, String>()
        val reduced = UsageEventReducer.reduce(
            windowStartMs = windowStartMs,
            windowEndMs = windowEndMs,
            rawEvents = rawEvents,
            initialState = carryState,
            privacyRuleLookup = { pkg, label ->
                ruleMap[pkg]?.let { PrivacyMode.fromStorage(it.mode) }
                    ?: PrivacyDefaults.classify(pkg, label).mode
            },
            labelResolver = { pkg ->
                labelCache.getOrPut(pkg) {
                    ruleMap[pkg]?.appLabel
                        ?: InstalledAppsScanner.resolveAppLabel(context, pkg)
                }
            },
            tzOffsetProvider = { utcMs -> TimeZone.getDefault().getOffset(utcMs) / 1000 },
            sessionIdFactory = { utcMs -> UlidGenerator.newUlid(utcMs) },
            trigger = trigger,
        )

        dao.commitUsageRun(
            drafts = reduced.drafts,
            cursorMs = windowEndMs,
            activePackage = reduced.nextState.activePackage,
            activeAppLabel = reduced.nextState.activeAppLabel,
            activeStartMs = reduced.nextState.activeStartMs,
            activeSessionId = reduced.nextState.activeSessionId,
            lastScreenState = reduced.nextState.lastScreenState,
            nowMs = nowMs,
        )

        settings.lastCollectUtcMs = nowMs
        settings.lastCollectStatus =
            "Collected ${reduced.contentEventsEmitted} events (${reduced.sessionsEmitted} sessions) via $trigger"

        val zone = ZoneId.systemDefault()
        val today = Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate()
        val todayStartMs = today.atStartOfDay(zone).toInstant().toEpochMilli()
        val deltaScreenMs = reduced.drafts
            .filter { it.kind == "screen_session" }
            .sumOf { d ->
                val s = maxOf(d.startUtcMs, todayStartMs)
                val e = minOf(d.endUtcMs, nowMs)
                (e - s).coerceAtLeast(0L)
            }
        if (deltaScreenMs > 0L) {
            settings.addTodayScreenMs(today.toString(), deltaScreenMs)
        }
        val deltaNotifs = reduced.drafts
            .filter { it.kind == "notification_summary" }
            .sumOf { (it.value ?: 0.0).toLong().coerceAtLeast(0L) }
        if (deltaNotifs > 0L) {
            settings.addTodayNotifications(today.toString(), deltaNotifs)
        }

        return CollectOutcome.Collected(
            eventsQueued = reduced.drafts.size,
            sessionsEmitted = reduced.sessionsEmitted,
            windowStartMs = windowStartMs,
            windowEndMs = windowEndMs,
        )
    }

    suspend fun setPaused(
        context: Context,
        dao: QueueDao,
        settings: SettingsStore,
        paused: Boolean,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        if (paused) {
            // Flush whatever occurred up to the moment user paused, closing active session cleanly.
            collectMutex.withLock {
                val state = dao.ensureInitialized(nowMs)
                if (!state.isPaused) {
                    if (UsagePermissionHelper.hasUsageAccess(context)) {
                        val usm = context.getSystemService(Context.USAGE_STATS_SERVICE) as? UsageStatsManager
                        if (usm != null && nowMs > state.lastUsageCursorMs) {
                            val clampedStart = maxOf(0L, nowMs - MAX_LOOKBACK_MS)
                            val startMs = maxOf(clampedStart, state.lastUsageCursorMs)
                            val ruleMap = dao.getAllPrivacyRules().associateBy { it.packageName }
                            val raw = queryRawEvents(usm, startMs, nowMs)
                            val reduced = UsageEventReducer.reduce(
                                windowStartMs = startMs,
                                windowEndMs = nowMs,
                                rawEvents = raw,
                                initialState = ReducerCarryState(
                                    activePackage = state.activePackage,
                                    activeAppLabel = state.activeAppLabel,
                                    activeStartMs = state.activeStartMs,
                                    activeSessionId = state.activeSessionId,
                                    lastScreenState = state.lastScreenState,
                                ),
                                privacyRuleLookup = { pkg, label ->
                                    ruleMap[pkg]?.let { PrivacyMode.fromStorage(it.mode) }
                                        ?: PrivacyDefaults.classify(pkg, label).mode
                                },
                                labelResolver = { pkg ->
                                    ruleMap[pkg]?.appLabel ?: InstalledAppsScanner.resolveAppLabel(context, pkg)
                                },
                                tzOffsetProvider = { utcMs -> TimeZone.getDefault().getOffset(utcMs) / 1000 },
                                sessionIdFactory = { utcMs -> UlidGenerator.newUlid(utcMs) },
                                trigger = "pause",
                                closingForPause = true,
                            )
                            dao.commitUsageRun(
                                drafts = reduced.drafts,
                                cursorMs = nowMs,
                                activePackage = null,
                                activeAppLabel = null,
                                activeStartMs = null,
                                activeSessionId = null,
                                lastScreenState = reduced.nextState.lastScreenState,
                                nowMs = nowMs,
                            )
                        }
                    }
                    val tz = TimeZone.getDefault().getOffset(nowMs) / 1000
                    dao.enqueueEvents(
                        listOf(
                            EventDraft(
                                source = "phone",
                                kind = "device_lifecycle",
                                startUtcMs = nowMs,
                                endUtcMs = nowMs,
                                tzOffsetSecs = tz,
                                metadataJson = """{"state":"agent_stop","reason":"paused"}""",
                            ),
                        ),
                        nowMs = nowMs,
                    )
                    dao.updatePausedAndClearActive(true)
                    settings.lastCollectStatus = "Paused by user"
                }
            }
        } else {
            collectMutex.withLock {
                val state = dao.ensureInitialized(nowMs)
                if (state.isPaused) {
                    val tz = TimeZone.getDefault().getOffset(nowMs) / 1000
                    dao.enqueueEvents(
                        listOf(
                            EventDraft(
                                source = "phone",
                                kind = "device_lifecycle",
                                startUtcMs = nowMs,
                                endUtcMs = nowMs,
                                tzOffsetSecs = tz,
                                metadataJson = """{"state":"agent_start","reason":"resumed"}""",
                            ),
                        ),
                        nowMs = nowMs,
                    )
                    dao.updatePausedAndClearActive(false)
                    dao.updateUsageCursor(nowMs)
                    settings.lastCollectStatus = "Resumed; ready to collect"
                }
            }
        }
    }

    private fun queryRawEvents(
        usm: UsageStatsManager,
        startMs: Long,
        endMs: Long,
    ): List<RawUsageEvent> {
        val events = usm.queryEvents(startMs, endMs) ?: return emptyList()
        val out = mutableListOf<RawUsageEvent>()
        val holder = UsageEvents.Event()
        while (events.hasNextEvent()) {
            if (!events.getNextEvent(holder)) break
            out += RawUsageEvent(
                timestampMs = holder.timeStamp,
                eventType = holder.eventType,
                packageName = holder.packageName,
            )
        }
        return out
    }

    private fun probeEarliestBufferedTimestamp(
        usm: UsageStatsManager,
        nowMs: Long,
    ): Long? {
        val startMs = maxOf(0L, nowMs - RETENTION_PROBE_LOOKBACK_MS)
        val events = usm.queryEvents(startMs, nowMs) ?: return null
        val holder = UsageEvents.Event()
        return if (events.hasNextEvent() && events.getNextEvent(holder)) {
            holder.timeStamp
        } else {
            null
        }
    }
}
