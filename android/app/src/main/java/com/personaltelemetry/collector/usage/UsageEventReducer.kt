package com.personaltelemetry.collector.usage

import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.PrivacyDefaults
import com.personaltelemetry.collector.data.PrivacyMode
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/** Standard `android.app.usage.UsageEvents.Event` type constants mapped for unit-testable reduction. */
object UsageEventTypes {
    const val ACTIVITY_RESUMED = 1
    const val ACTIVITY_PAUSED = 2
    const val NOTIFICATION_INTERRUPTION = 12
    const val SCREEN_INTERACTIVE = 15
    const val SCREEN_NON_INTERACTIVE = 16
    const val KEYGUARD_SHOWN = 17
    const val KEYGUARD_HIDDEN = 18
    const val DEVICE_SHUTDOWN = 26
    const val DEVICE_STARTUP = 27
}

data class RawUsageEvent(
    val timestampMs: Long,
    val eventType: Int,
    val packageName: String? = null,
)

data class ReducerCarryState(
    val activePackage: String? = null,
    val activeAppLabel: String? = null,
    val activeStartMs: Long? = null,
    val activeSessionId: String? = null,
    val lastScreenState: String? = null,
)

data class ReduceOutput(
    val drafts: List<EventDraft>,
    val nextState: ReducerCarryState,
    val sessionsEmitted: Int,
    val contentEventsEmitted: Int,
)

/**
 * Pure, deterministic reducer converting Android `UsageEvents` into server-validated
 * `screen_session`, `screen_state`, `device_lifecycle`, and `usage_checkpoint` drafts.
 */
object UsageEventReducer {
    const val DEFAULT_MIN_SESSION_MS = 500L
    const val DEFAULT_INTRA_APP_BRIDGE_MS = 2_000L

    fun reduce(
        windowStartMs: Long,
        windowEndMs: Long,
        rawEvents: List<RawUsageEvent>,
        initialState: ReducerCarryState,
        privacyRuleLookup: (packageName: String, appLabel: String) -> PrivacyMode,
        labelResolver: (packageName: String) -> String,
        tzOffsetProvider: (utcMs: Long) -> Int,
        sessionIdFactory: (utcMs: Long) -> String,
        trigger: String,
        closingForPause: Boolean = false,
        minSessionDurationMs: Long = DEFAULT_MIN_SESSION_MS,
        intraAppBridgeMs: Long = DEFAULT_INTRA_APP_BRIDGE_MS,
    ): ReduceOutput {
        if (windowEndMs <= windowStartMs) {
            return ReduceOutput(
                drafts = emptyList(),
                nextState = initialState,
                sessionsEmitted = 0,
                contentEventsEmitted = 0,
            )
        }

        val ordered = rawEvents
            .filter { it.timestampMs in windowStartMs..windowEndMs }
            .sortedBy { it.timestampMs }

        val skipIndices = findBridgedIntraAppTransitions(ordered, intraAppBridgeMs)

        var activePkg = initialState.activePackage
        var activeLabel = initialState.activeAppLabel
        var activeStart = initialState.activeStartMs?.coerceAtMost(windowEndMs)
        var activeSessionId = initialState.activeSessionId
        var lastScreenState = initialState.lastScreenState
        var lastScreenStateTs = Long.MIN_VALUE

        val drafts = mutableListOf<EventDraft>()
        var sessionsEmitted = 0
        val visibleNotifCounts = LinkedHashMap<String, Int>()
        var privateNotifCount = 0

        fun emitClosedSession(endMs: Long, reason: String, clearActive: Boolean) {
            val pkg = activePkg ?: return
            val label = activeLabel ?: pkg
            val startMs = activeStart ?: return
            val sid = activeSessionId ?: sessionIdFactory(startMs)
            val clampedEnd = maxOf(endMs, startMs)
            val durationMs = clampedEnd - startMs

            if (durationMs >= minSessionDurationMs) {
                val mode = privacyRuleLookup(pkg, label)
                if (mode != PrivacyMode.OMIT) {
                    val emittedPkg: String
                    val emittedApp: String
                    if (mode == PrivacyMode.PRIVATE) {
                        emittedPkg = "(private)"
                        emittedApp = "(private)"
                    } else {
                        emittedPkg = PrivacyDefaults.sanitizePackage(pkg)
                        emittedApp = PrivacyDefaults.sanitizeLabel(label, emittedPkg)
                    }

                    val meta = buildJsonObject {
                        put("package", emittedPkg)
                        put("app", emittedApp)
                        put("session_id", sid)
                        put("closed_reason", reason)
                        put("duration_ms", durationMs)
                    }.toString()

                    drafts += EventDraft(
                        source = "phone",
                        kind = "screen_session",
                        startUtcMs = startMs,
                        endUtcMs = clampedEnd,
                        tzOffsetSecs = tzOffsetProvider(startMs),
                        value = durationMs / 1000.0,
                        metadataJson = meta,
                    )
                    sessionsEmitted += 1
                }
                if (clearActive) {
                    activePkg = null
                    activeLabel = null
                    activeStart = null
                    activeSessionId = null
                } else {
                    // Carry active session across flush boundary with same session_id.
                    activeStart = clampedEnd
                    activeSessionId = sid
                }
            } else if (clearActive) {
                activePkg = null
                activeLabel = null
                activeStart = null
                activeSessionId = null
            }
        }

        fun emitScreenState(ts: Long, state: String) {
            if (lastScreenState == state && lastScreenStateTs == ts) return
            lastScreenState = state
            lastScreenStateTs = ts
            val meta = buildJsonObject {
                put("state", state)
                put("reason", "usage_events")
            }.toString()
            drafts += EventDraft(
                source = "phone",
                kind = "screen_state",
                startUtcMs = ts,
                endUtcMs = ts,
                tzOffsetSecs = tzOffsetProvider(ts),
                value = null,
                metadataJson = meta,
            )
        }

        fun emitLifecycle(ts: Long, state: String) {
            val meta = buildJsonObject {
                put("state", state)
                put("reason", "usage_events")
            }.toString()
            drafts += EventDraft(
                source = "phone",
                kind = "device_lifecycle",
                startUtcMs = ts,
                endUtcMs = ts,
                tzOffsetSecs = tzOffsetProvider(ts),
                value = null,
                metadataJson = meta,
            )
        }

        for ((idx, ev) in ordered.withIndex()) {
            if (idx in skipIndices) continue
            val ts = ev.timestampMs

            when (ev.eventType) {
                UsageEventTypes.ACTIVITY_RESUMED -> {
                    val pkg = ev.packageName?.trim().orEmpty()
                    if (pkg.isEmpty()) continue
                    if (activePkg == pkg && activeStart != null) {
                        // Already active in the same app (e.g. intra-app activity change).
                        continue
                    }
                    if (activePkg != null) {
                        emitClosedSession(endMs = ts, reason = "app_switch", clearActive = true)
                    }
                    val label = PrivacyDefaults.sanitizeLabel(labelResolver(pkg), pkg)
                    activePkg = pkg
                    activeLabel = label
                    activeStart = ts
                    activeSessionId = sessionIdFactory(ts)
                }

                UsageEventTypes.ACTIVITY_PAUSED -> {
                    val pkg = ev.packageName?.trim().orEmpty()
                    if (activePkg != null && (pkg.isEmpty() || activePkg == pkg)) {
                        emitClosedSession(endMs = ts, reason = "app_switch", clearActive = true)
                    }
                }

                UsageEventTypes.SCREEN_INTERACTIVE -> {
                    emitScreenState(ts, "screen_on")
                }

                UsageEventTypes.SCREEN_NON_INTERACTIVE -> {
                    emitClosedSession(endMs = ts, reason = "screen_off", clearActive = true)
                    emitScreenState(ts, "screen_off")
                }

                UsageEventTypes.KEYGUARD_SHOWN -> {
                    emitClosedSession(endMs = ts, reason = "keyguard_lock", clearActive = true)
                    emitScreenState(ts, "locked")
                }

                UsageEventTypes.KEYGUARD_HIDDEN -> {
                    emitScreenState(ts, "unlocked")
                }

                UsageEventTypes.DEVICE_SHUTDOWN -> {
                    emitClosedSession(endMs = ts, reason = "screen_off", clearActive = true)
                    emitLifecycle(ts, "shutdown")
                }

                UsageEventTypes.DEVICE_STARTUP -> {
                    emitClosedSession(endMs = ts, reason = "flush", clearActive = true)
                    emitLifecycle(ts, "boot")
                }

                UsageEventTypes.NOTIFICATION_INTERRUPTION -> {
                    val pkg = ev.packageName?.trim().orEmpty()
                    if (pkg.isNotEmpty()) {
                        val label = PrivacyDefaults.sanitizeLabel(labelResolver(pkg), pkg)
                        when (privacyRuleLookup(pkg, label)) {
                            PrivacyMode.OMIT -> {}
                            PrivacyMode.PRIVATE -> privateNotifCount += 1
                            PrivacyMode.VISIBLE -> {
                                visibleNotifCounts[pkg] = (visibleNotifCounts[pkg] ?: 0) + 1
                            }
                        }
                    }
                }
            }
        }

        if (activePkg != null) {
            emitClosedSession(
                endMs = windowEndMs,
                reason = if (closingForPause) "pause" else "flush",
                clearActive = closingForPause,
            )
        }

        val notifTz = tzOffsetProvider(windowEndMs)
        for ((pkg, count) in visibleNotifCounts) {
            if (count <= 0) continue
            val cleanPkg = PrivacyDefaults.sanitizePackage(pkg)
            val cleanApp = PrivacyDefaults.sanitizeLabel(labelResolver(pkg), cleanPkg)
            val meta = buildJsonObject {
                put("package", cleanPkg)
                put("app", cleanApp)
                put("count", count)
            }.toString()
            drafts += EventDraft(
                source = "phone",
                kind = "notification_summary",
                startUtcMs = windowStartMs,
                endUtcMs = windowEndMs,
                tzOffsetSecs = notifTz,
                value = count.toDouble(),
                metadataJson = meta,
            )
        }
        if (privateNotifCount > 0) {
            val meta = buildJsonObject {
                put("package", "(private)")
                put("app", "(private)")
                put("count", privateNotifCount)
            }.toString()
            drafts += EventDraft(
                source = "phone",
                kind = "notification_summary",
                startUtcMs = windowStartMs,
                endUtcMs = windowEndMs,
                tzOffsetSecs = notifTz,
                value = privateNotifCount.toDouble(),
                metadataJson = meta,
            )
        }

        val contentCount = drafts.size
        val checkpointMeta = buildJsonObject {
            put("events_emitted", contentCount)
            put("sessions_emitted", sessionsEmitted)
            put("trigger", trigger)
        }.toString()

        drafts += EventDraft(
            source = "phone",
            kind = "usage_checkpoint",
            startUtcMs = windowStartMs,
            endUtcMs = windowEndMs,
            tzOffsetSecs = tzOffsetProvider(windowEndMs),
            value = (windowEndMs - windowStartMs) / 1000.0,
            metadataJson = checkpointMeta,
        )

        val nextCarry = if (closingForPause) {
            ReducerCarryState(lastScreenState = lastScreenState)
        } else {
            ReducerCarryState(
                activePackage = activePkg,
                activeAppLabel = activeLabel,
                activeStartMs = activeStart,
                activeSessionId = activeSessionId,
                lastScreenState = lastScreenState,
            )
        }

        return ReduceOutput(
            drafts = drafts,
            nextState = nextCarry,
            sessionsEmitted = sessionsEmitted,
            contentEventsEmitted = contentCount,
        )
    }

    private fun findBridgedIntraAppTransitions(
        ordered: List<RawUsageEvent>,
        intraAppBridgeMs: Long,
    ): Set<Int> {
        val skipped = HashSet<Int>()
        for (i in ordered.indices) {
            if (i in skipped) continue
            val pauseEv = ordered[i]
            if (pauseEv.eventType != UsageEventTypes.ACTIVITY_PAUSED) continue
            val pkg = pauseEv.packageName?.trim().orEmpty()
            if (pkg.isEmpty()) continue

            var j = i + 1
            while (j < ordered.size) {
                val cand = ordered[j]
                if (cand.timestampMs - pauseEv.timestampMs > intraAppBridgeMs) break
                when (cand.eventType) {
                    UsageEventTypes.SCREEN_NON_INTERACTIVE,
                    UsageEventTypes.KEYGUARD_SHOWN,
                    UsageEventTypes.DEVICE_SHUTDOWN,
                    -> break
                    UsageEventTypes.ACTIVITY_RESUMED -> {
                        val nextPkg = cand.packageName?.trim().orEmpty()
                        if (nextPkg == pkg) {
                            skipped += i
                            skipped += j
                        }
                        break
                    }
                }
                j++
            }
        }
        return skipped
    }
}
