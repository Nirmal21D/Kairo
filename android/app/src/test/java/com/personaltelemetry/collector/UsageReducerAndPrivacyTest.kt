package com.personaltelemetry.collector

import android.app.Application
import android.content.Context
import android.util.Base64
import androidx.room.Room
import androidx.sqlite.db.SupportSQLiteDatabase
import androidx.sqlite.db.SupportSQLiteOpenHelper
import androidx.sqlite.db.framework.FrameworkSQLiteOpenHelperFactory
import androidx.test.core.app.ApplicationProvider
import com.personaltelemetry.collector.data.PrivacyDefaults
import com.personaltelemetry.collector.data.PrivacyMode
import com.personaltelemetry.collector.data.QueueDatabase
import com.personaltelemetry.collector.data.ScannedAppInfo
import com.personaltelemetry.collector.data.SettingsStore
import com.personaltelemetry.collector.data.TokenCipher
import com.personaltelemetry.collector.usage.RawUsageEvent
import com.personaltelemetry.collector.usage.ReducerCarryState
import com.personaltelemetry.collector.usage.UsageEventReducer
import com.personaltelemetry.collector.usage.UsageEventTypes
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class UsageReducerAndPrivacyTest {

    private val testCipher = object : TokenCipher {
        override fun encrypt(plaintext: String): String =
            Base64.encodeToString(plaintext.toByteArray(Charsets.UTF_8), Base64.NO_WRAP)

        override fun decrypt(encoded: String): String =
            String(Base64.decode(encoded, Base64.NO_WRAP), Charsets.UTF_8)
    }

    @Test
    fun privacyDefaultsClassifySensitiveAppsAndSanitizeLabels() {
        assertEquals(PrivacyMode.PRIVATE, PrivacyDefaults.classify("com.whatsapp", "WhatsApp").mode)
        assertEquals(PrivacyMode.PRIVATE, PrivacyDefaults.classify("com.phonepe.app", "PhonePe").mode)
        assertEquals(PrivacyMode.PRIVATE, PrivacyDefaults.classify("com.sec.android.app.shealth", "Samsung Health").mode)
        assertEquals(PrivacyMode.PRIVATE, PrivacyDefaults.classify("com.custom.mybank.mobile", "My Bank").mode)
        assertEquals(PrivacyMode.VISIBLE, PrivacyDefaults.classify("com.reddit.frontpage", "Reddit").mode)

        val clean = PrivacyDefaults.sanitizeLabel("Foo / Bar\\Baz https://bad", "com.foo")
        assertFalse(clean.contains('/'))
        assertFalse(clean.contains('\\'))
        assertFalse(clean.contains("://"))
    }

    @Test
    fun reducerBridgesIntraAppTransitionsEnforcesPrivacyAndCarriesSessionIdAcrossFlush() {
        val w1Start = 10_000L
        val w1End = 70_000L

        val w1Events = listOf(
            RawUsageEvent(12_000L, UsageEventTypes.SCREEN_INTERACTIVE, "android"),
            // Reddit opens, bounces internally for 300ms -> should bridge into ONE session.
            RawUsageEvent(15_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.reddit.frontpage"),
            RawUsageEvent(20_000L, UsageEventTypes.ACTIVITY_PAUSED, "com.reddit.frontpage"),
            RawUsageEvent(20_300L, UsageEventTypes.ACTIVITY_RESUMED, "com.reddit.frontpage"),
            // Switch to WhatsApp (PRIVATE) at 30_000L.
            RawUsageEvent(30_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.whatsapp"),
            // Switch to PhonePe (OMIT) at 40_000L -> should not emit any screen_session.
            RawUsageEvent(40_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.phonepe.app"),
            // Switch to Instagram at 50_000L and stay open through window end (70_000L).
            RawUsageEvent(50_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.instagram.android"),
        )

        var sidCounter = 0
        val out1 = UsageEventReducer.reduce(
            windowStartMs = w1Start,
            windowEndMs = w1End,
            rawEvents = w1Events,
            initialState = ReducerCarryState(),
            privacyRuleLookup = { pkg, _ ->
                when (pkg) {
                    "com.phonepe.app" -> PrivacyMode.OMIT
                    else -> PrivacyDefaults.classify(pkg).mode
                }
            },
            labelResolver = { pkg -> pkg.substringAfterLast('.') },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { "sid_${++sidCounter}" },
            trigger = "periodic_work",
        )

        val sessions1 = out1.drafts.filter { it.kind == "screen_session" }
        assertEquals(3, sessions1.size) // Reddit, (private) WhatsApp, Instagram flush; PhonePe omitted!

        val redditMeta = Json.parseToJsonElement(sessions1[0].metadataJson).jsonObject
        assertEquals("com.reddit.frontpage", redditMeta["package"]!!.jsonPrimitive.content)
        assertEquals("app_switch", redditMeta["closed_reason"]!!.jsonPrimitive.content)
        assertEquals(15_000L, sessions1[0].endUtcMs - sessions1[0].startUtcMs)
        assertEquals("app", redditMeta["category"]!!.jsonPrimitive.content)

        val whatsappMeta = Json.parseToJsonElement(sessions1[1].metadataJson).jsonObject
        assertEquals("(private)", whatsappMeta["package"]!!.jsonPrimitive.content)
        assertEquals("(private)", whatsappMeta["app"]!!.jsonPrimitive.content)

        val instaFlushMeta = Json.parseToJsonElement(sessions1[2].metadataJson).jsonObject
        val instaSid = instaFlushMeta["session_id"]!!.jsonPrimitive.content
        assertEquals("flush", instaFlushMeta["closed_reason"]!!.jsonPrimitive.content)

        val checkpoint1 = out1.drafts.last()
        assertEquals("usage_checkpoint", checkpoint1.kind)
        assertEquals(w1Start, checkpoint1.startUtcMs)
        assertEquals(w1End, checkpoint1.endUtcMs)
        val cp1Meta = Json.parseToJsonElement(checkpoint1.metadataJson).jsonObject
        assertEquals("periodic_work", cp1Meta["trigger"]!!.jsonPrimitive.content)
        assertEquals("3", cp1Meta["sessions_emitted"]!!.jsonPrimitive.content)

        // Window 2: screen turns off at 85_000L; carried Instagram chunk reuses instaSid.
        val out2 = UsageEventReducer.reduce(
            windowStartMs = w1End,
            windowEndMs = 100_000L,
            rawEvents = listOf(
                RawUsageEvent(85_000L, UsageEventTypes.SCREEN_NON_INTERACTIVE, "android"),
            ),
            initialState = out1.nextState,
            privacyRuleLookup = { pkg, _ -> PrivacyDefaults.classify(pkg).mode },
            labelResolver = { pkg -> pkg },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { "sid_${++sidCounter}" },
            trigger = "app_open",
        )

        val sessions2 = out2.drafts.filter { it.kind == "screen_session" }
        assertEquals(1, sessions2.size)
        val instaEndMeta = Json.parseToJsonElement(sessions2[0].metadataJson).jsonObject
        assertEquals(instaSid, instaEndMeta["session_id"]!!.jsonPrimitive.content)
        assertEquals("screen_off", instaEndMeta["closed_reason"]!!.jsonPrimitive.content)
        assertEquals(15_000L, sessions2[0].endUtcMs - sessions2[0].startUtcMs)
        assertNull(out2.nextState.activePackage)

        val screenStates2 = out2.drafts.filter { it.kind == "screen_state" }
        assertEquals(1, screenStates2.size)
        val ssMeta = Json.parseToJsonElement(screenStates2[0].metadataJson).jsonObject
        assertEquals("screen_off", ssMeta["state"]!!.jsonPrimitive.content)

        // Notification interruptions obey Visible / Private / Omit rules cleanly.
        val notifOut = UsageEventReducer.reduce(
            windowStartMs = 100_000L,
            windowEndMs = 120_000L,
            rawEvents = listOf(
                RawUsageEvent(102_000L, UsageEventTypes.NOTIFICATION_INTERRUPTION, "com.reddit.frontpage"),
                RawUsageEvent(103_000L, UsageEventTypes.NOTIFICATION_INTERRUPTION, "com.reddit.frontpage"),
                RawUsageEvent(104_000L, UsageEventTypes.NOTIFICATION_INTERRUPTION, "com.whatsapp"),
                RawUsageEvent(105_000L, UsageEventTypes.NOTIFICATION_INTERRUPTION, "org.telegram.messenger"),
                RawUsageEvent(106_000L, UsageEventTypes.NOTIFICATION_INTERRUPTION, "com.phonepe.app"),
            ),
            initialState = ReducerCarryState(),
            privacyRuleLookup = { pkg, _ ->
                when (pkg) {
                    "com.phonepe.app" -> PrivacyMode.OMIT
                    else -> PrivacyDefaults.classify(pkg).mode
                }
            },
            labelResolver = { pkg -> if (pkg == "com.reddit.frontpage") "Reddit" else pkg },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { "sid_n" },
            trigger = "periodic_work",
        )
        val notifs = notifOut.drafts.filter { it.kind == "notification_summary" }
        assertEquals(2, notifs.size) // Reddit (2) + combined (private) (2); PhonePe omitted!
        assertEquals(2.0, notifs[0].value!!, 0.01)
        val nReddit = Json.parseToJsonElement(notifs[0].metadataJson).jsonObject
        assertEquals("com.reddit.frontpage", nReddit["package"]!!.jsonPrimitive.content)
        assertEquals(2.0, notifs[1].value!!, 0.01)
        val nPriv = Json.parseToJsonElement(notifs[1].metadataJson).jsonObject
        assertEquals("(private)", nPriv["package"]!!.jsonPrimitive.content)
    }

    @Test
    fun staleSyncWarningAndRetentionCalculationWorkCleanly() {
        val context: Context = ApplicationProvider.getApplicationContext()
        val settings = SettingsStore(context, testCipher)
        settings.serverUrl = "http://100.75.204.81:8080"
        settings.setDeviceToken("pth_test")

        val t0 = 1_700_000_000_000L
        settings.lastSyncUtcMs = t0
        assertFalse(settings.isStaleSync(nowMs = t0 + 11L * 3600L * 1000L))
        assertTrue(settings.isStaleSync(nowMs = t0 + 13L * 3600L * 1000L))
        assertEquals(13L, settings.staleSyncAgeHours(nowMs = t0 + 13L * 3600L * 1000L))

        settings.recordObservedUsageTimestamp(t0)
        settings.recordObservedUsageTimestamp(t0 + 5_000L) // Should keep older timestamp.
        assertEquals(t0, settings.earliestRetentionMs)
        assertEquals(24.0, settings.observedRetentionHours(t0 + 24L * 3600L * 1000L)!!, 0.01)
    }

    @Test
    fun roomMigrationFromV1PreservesEpochSeqAndSupportsPrivacyRules() = runTest {
        val context: Context = ApplicationProvider.getApplicationContext()
        val dbName = "migration_test.db"
        context.deleteDatabase(dbName)

        // Create authentic v1 SQLite database manually.
        val helper = FrameworkSQLiteOpenHelperFactory().create(
            SupportSQLiteOpenHelper.Configuration.builder(context)
                .name(dbName)
                .callback(object : SupportSQLiteOpenHelper.Callback(1) {
                    override fun onCreate(db: SupportSQLiteDatabase) {
                        db.execSQL(
                            """
                            CREATE TABLE IF NOT EXISTS agent_state (
                                id INTEGER NOT NULL PRIMARY KEY,
                                epoch TEXT NOT NULL,
                                next_seq INTEGER NOT NULL,
                                last_usage_cursor_ms INTEGER NOT NULL,
                                is_paused INTEGER NOT NULL
                            )
                            """.trimIndent(),
                        )
                        db.execSQL(
                            """
                            CREATE TABLE IF NOT EXISTS outbound_events (
                                seq INTEGER NOT NULL PRIMARY KEY,
                                source TEXT NOT NULL,
                                kind TEXT NOT NULL,
                                start_utc_ms INTEGER NOT NULL,
                                end_utc_ms INTEGER NOT NULL,
                                tz_offset_secs INTEGER NOT NULL,
                                value REAL,
                                metadata_json TEXT NOT NULL,
                                created_at_ms INTEGER NOT NULL
                            )
                            """.trimIndent(),
                        )
                        db.execSQL(
                            """
                            CREATE TABLE IF NOT EXISTS quarantined_events (
                                id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
                                seq INTEGER NOT NULL,
                                reason TEXT NOT NULL,
                                http_status INTEGER NOT NULL,
                                raw_json TEXT NOT NULL,
                                quarantined_at_ms INTEGER NOT NULL
                            )
                            """.trimIndent(),
                        )
                        db.execSQL(
                            "INSERT INTO agent_state (id, epoch, next_seq, last_usage_cursor_ms, is_paused) VALUES (1, 'EP_M1', 5, 100000, 0)",
                        )
                        db.execSQL(
                            "INSERT INTO outbound_events (seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata_json, created_at_ms) VALUES (4, 'phone', 'screen_state', 90000, 90000, 19800, NULL, '{\"state\":\"screen_on\"}', 90000)",
                        )
                        db.execSQL(
                            "INSERT INTO quarantined_events (seq, reason, http_status, raw_json, quarantined_at_ms) VALUES (2, 'bad_payload', 400, '{}', 80000)",
                        )
                    }

                    override fun onUpgrade(db: SupportSQLiteDatabase, oldVersion: Int, newVersion: Int) {}
                })
                .build(),
        )
        helper.writableDatabase.close()

        val migratedDb = Room.databaseBuilder(context, QueueDatabase::class.java, dbName)
            .addMigrations(QueueDatabase.MIGRATION_1_2, QueueDatabase.MIGRATION_2_3)
            .allowMainThreadQueries()
            .build()

        val dao = migratedDb.queueDao()
        val state = dao.getState()!!
        assertEquals("EP_M1", state.epoch)
        assertEquals(5L, state.nextSeq)
        assertNull(state.activePackage)

        // Seeded v1 outbound & quarantined rows survive v1 -> v3 migration intact.
        val queued = dao.fetchBatch(10)
        assertEquals(1, queued.size)
        assertEquals(4L, queued[0].seq)
        assertEquals(1, dao.observeQuarantinedCount().first())

        dao.syncDiscoveredApps(
            listOf(
                ScannedAppInfo("com.whatsapp", "WhatsApp", isSystemApp = false),
                ScannedAppInfo("com.reddit.frontpage", "Reddit", isSystemApp = false),
            ),
            nowMs = 200_000L,
        )
        dao.updatePrivacyMode("com.reddit.frontpage", PrivacyMode.OMIT.storageKey, nowMs = 205_000L)
        // Re-scanning must not clobber user edit.
        dao.syncDiscoveredApps(
            listOf(
                ScannedAppInfo("com.whatsapp", "WhatsApp", isSystemApp = false),
                ScannedAppInfo("com.reddit.frontpage", "Reddit", isSystemApp = false),
            ),
            nowMs = 210_000L,
        )

        val rules = dao.getAllPrivacyRules().associateBy { it.packageName }
        assertEquals(PrivacyMode.PRIVATE.storageKey, rules["com.whatsapp"]!!.mode)
        assertEquals(PrivacyMode.OMIT.storageKey, rules["com.reddit.frontpage"]!!.mode)

        migratedDb.close()
        context.deleteDatabase(dbName)
    }

    @Test
    fun roomMigrationFromV2ToV3PreservesActiveStateAndSupportsStepBucketStates() = runTest {
        val context: Context = ApplicationProvider.getApplicationContext()
        val dbName = "migration_v2_v3_test.db"
        context.deleteDatabase(dbName)

        // Create authentic v2 SQLite database manually with active_* state and privacy rules.
        val helper = FrameworkSQLiteOpenHelperFactory().create(
            SupportSQLiteOpenHelper.Configuration.builder(context)
                .name(dbName)
                .callback(object : SupportSQLiteOpenHelper.Callback(2) {
                    override fun onCreate(db: SupportSQLiteDatabase) {
                        db.execSQL(
                            """
                            CREATE TABLE IF NOT EXISTS agent_state (
                                id INTEGER NOT NULL PRIMARY KEY,
                                epoch TEXT NOT NULL,
                                next_seq INTEGER NOT NULL,
                                last_usage_cursor_ms INTEGER NOT NULL,
                                is_paused INTEGER NOT NULL,
                                active_package TEXT,
                                active_app_label TEXT,
                                active_start_ms INTEGER,
                                active_session_id TEXT,
                                last_screen_state TEXT
                            )
                            """.trimIndent(),
                        )
                        db.execSQL(
                            """
                            CREATE TABLE IF NOT EXISTS outbound_events (
                                seq INTEGER NOT NULL PRIMARY KEY,
                                source TEXT NOT NULL,
                                kind TEXT NOT NULL,
                                start_utc_ms INTEGER NOT NULL,
                                end_utc_ms INTEGER NOT NULL,
                                tz_offset_secs INTEGER NOT NULL,
                                value REAL,
                                metadata_json TEXT NOT NULL,
                                created_at_ms INTEGER NOT NULL
                            )
                            """.trimIndent(),
                        )
                        db.execSQL(
                            """
                            CREATE TABLE IF NOT EXISTS quarantined_events (
                                id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
                                seq INTEGER NOT NULL,
                                reason TEXT NOT NULL,
                                http_status INTEGER NOT NULL,
                                raw_json TEXT NOT NULL,
                                quarantined_at_ms INTEGER NOT NULL
                            )
                            """.trimIndent(),
                        )
                        db.execSQL(
                            """
                            CREATE TABLE IF NOT EXISTS app_privacy_rules (
                                package_name TEXT NOT NULL PRIMARY KEY,
                                app_label TEXT NOT NULL,
                                mode TEXT NOT NULL,
                                auto_reason TEXT,
                                is_system_app INTEGER NOT NULL,
                                user_edited INTEGER NOT NULL,
                                updated_at_ms INTEGER NOT NULL
                            )
                            """.trimIndent(),
                        )
                        db.execSQL(
                            "INSERT INTO agent_state (id, epoch, next_seq, last_usage_cursor_ms, is_paused, active_package, active_app_label, active_start_ms, active_session_id, last_screen_state) VALUES (1, 'EP_M2', 42, 300000, 0, 'com.reddit.frontpage', 'Reddit', 295000, 'sid-99', 'screen_on')",
                        )
                        db.execSQL(
                            "INSERT INTO app_privacy_rules (package_name, app_label, mode, auto_reason, is_system_app, user_edited, updated_at_ms) VALUES ('com.custom.vault', 'Vault', '${PrivacyMode.OMIT.storageKey}', NULL, 0, 1, 250000)",
                        )
                    }

                    override fun onUpgrade(db: SupportSQLiteDatabase, oldVersion: Int, newVersion: Int) {}
                })
                .build(),
        )
        helper.writableDatabase.close()

        val migratedDb = Room.databaseBuilder(context, QueueDatabase::class.java, dbName)
            .addMigrations(QueueDatabase.MIGRATION_1_2, QueueDatabase.MIGRATION_2_3)
            .allowMainThreadQueries()
            .build()

        val dao = migratedDb.queueDao()
        val state = dao.getState()!!
        assertEquals("EP_M2", state.epoch)
        assertEquals(42L, state.nextSeq)
        assertEquals("com.reddit.frontpage", state.activePackage)
        assertEquals("sid-99", state.activeSessionId)

        val rules = dao.getAllPrivacyRules().associateBy { it.packageName }
        assertEquals(PrivacyMode.OMIT.storageKey, rules["com.custom.vault"]!!.mode)
        assertTrue(rules["com.custom.vault"]!!.userEdited)

        // Verify v3 step_bucket_states table works cleanly after migration.
        dao.upsertStepBucketStates(
            listOf(
                com.personaltelemetry.collector.data.StepBucketStateEntity(
                    bucketStartMs = 1_796_581_800_000L,
                    emittedThroughMs = 1_796_585_400_000L,
                    emittedSteps = 510L,
                ),
            ),
        )
        val stepsStates = dao.getStepBucketStates(1_796_581_800_000L)
        assertEquals(1, stepsStates.size)
        assertEquals(510L, stepsStates[0].emittedSteps)

        migratedDb.close()
        context.deleteDatabase(dbName)
    }

    @Test
    fun offlineTodayInsightsRespectPrivacyAndComputeDoomscrollStreaks() {
        val dayStart = 1_796_581_800_000L
        val raw = listOf(
            RawUsageEvent(dayStart + 10_000L, UsageEventTypes.SCREEN_INTERACTIVE, "android"),
            // 25m continuous Instagram session -> flagged as feed stretch
            RawUsageEvent(dayStart + 20_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.instagram.android"),
            RawUsageEvent(dayStart + 1_520_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.whatsapp"),
            // WhatsApp is PRIVATE -> masked as "(private)"
            RawUsageEvent(dayStart + 1_700_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.phonepe.app"),
            // PhonePe is OMIT -> completely excluded
            RawUsageEvent(dayStart + 1_800_000L, UsageEventTypes.SCREEN_NON_INTERACTIVE, "android"),
            RawUsageEvent(dayStart + 1_000_000L, UsageEventTypes.NOTIFICATION_INTERRUPTION, "com.instagram.android"),
            RawUsageEvent(dayStart + 1_600_000L, UsageEventTypes.NOTIFICATION_INTERRUPTION, "com.whatsapp"),
        )
        val insights = com.personaltelemetry.collector.usage.UsageCollector.summarizeDayInsightsFromEvents(
            dayStartMs = dayStart,
            nowMs = dayStart + 1_900_000L,
            rawEvents = raw,
            privacyRuleLookup = { pkg, _ ->
                if (pkg == "com.phonepe.app") PrivacyMode.OMIT else PrivacyDefaults.classify(pkg).mode
            },
            labelResolver = { pkg -> pkg.substringAfterLast('.').replaceFirstChar { it.uppercase() } },
        )
        assertEquals(1_680_000L, insights.totalScreenMs)
        assertEquals(2L, insights.notificationCount)
        assertEquals(2, insights.topApps.size)
        assertTrue(insights.topApps.any { it.appLabel == "(private)" })
        assertFalse(insights.topApps.any { it.packageName.contains("phonepe") })
        assertEquals(1_500_000L, insights.longestFeedStreakMs)
    }

    @Test
    fun screenTransitionBufferInjectsMissingEventsAndDedupsAgainstUsageEvents() {
        val context: Context = ApplicationProvider.getApplicationContext()
        val settings = SettingsStore(context, testCipher)
        settings.recordScreenTransition(100_000L, UsageEventTypes.SCREEN_NON_INTERACTIVE)
        settings.recordScreenTransition(200_000L, UsageEventTypes.SCREEN_INTERACTIVE)

        val drained = settings.drainScreenTransitions(90_000L, 210_000L)
        assertEquals(2, drained.size)
        // Re-draining same range must return empty.
        assertEquals(0, settings.drainScreenTransitions(90_000L, 210_000L).size)

        val usageEvents = listOf(
            RawUsageEvent(95_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.sec.android.app.camera"),
            RawUsageEvent(201_000L, UsageEventTypes.SCREEN_INTERACTIVE, "android"),
        )
        val merged = UsageEventReducer.mergeSupplementalScreenEvents(usageEvents, drained)
        assertEquals(3, merged.size) // Missing SCREEN_NON_INTERACTIVE added; duplicate SCREEN_INTERACTIVE skipped.

        val out = UsageEventReducer.reduce(
            windowStartMs = 90_000L,
            windowEndMs = 210_000L,
            rawEvents = merged,
            initialState = ReducerCarryState(),
            privacyRuleLookup = { pkg, _ -> PrivacyDefaults.classify(pkg).mode },
            labelResolver = { "Camera" },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { "sid_buf" },
            trigger = "periodic_work",
        )
        val cam = out.drafts.first { it.kind == "screen_session" }
        assertEquals(100_000L, cam.endUtcMs)
        val camMeta = Json.parseToJsonElement(cam.metadataJson).jsonObject
        assertEquals("screen_off", camMeta["closed_reason"]!!.jsonPrimitive.content)

        val states = out.drafts.filter { it.kind == "screen_state" }
        assertEquals(2, states.size)
        val offMeta = Json.parseToJsonElement(states[0].metadataJson).jsonObject
        val onMeta = Json.parseToJsonElement(states[1].metadataJson).jsonObject
        assertEquals("screen_off", offMeta["state"]!!.jsonPrimitive.content)
        assertEquals("broadcast_receiver", offMeta["reason"]!!.jsonPrimitive.content)
        assertEquals("screen_on", onMeta["state"]!!.jsonPrimitive.content)
        assertEquals("usage_events", onMeta["reason"]!!.jsonPrimitive.content)
    }

    @Test
    fun powerManagerAndKeyguardReconcileCloseOrphanedSessionAtWindowEnd() {
        val out1 = UsageEventReducer.reduce(
            windowStartMs = 40_000L,
            windowEndMs = 120_000L,
            rawEvents = listOf(
                RawUsageEvent(50_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.reddit.frontpage"),
            ),
            initialState = ReducerCarryState(lastScreenState = "unlocked"),
            privacyRuleLookup = { pkg, _ -> PrivacyDefaults.classify(pkg).mode },
            labelResolver = { "Reddit" },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { "sid_pm" },
            trigger = "periodic_work",
            isInteractiveNow = false,
            isLockedNow = true,
        )
        val closed = out1.drafts.filter { it.kind == "screen_session" }
        assertEquals(1, closed.size)
        assertEquals(120_000L, closed[0].endUtcMs)
        assertEquals(
            "screen_off",
            Json.parseToJsonElement(closed[0].metadataJson).jsonObject["closed_reason"]!!.jsonPrimitive.content,
        )
        assertNull(out1.nextState.activePackage)

        val states = out1.drafts.filter { it.kind == "screen_state" }
        assertEquals(2, states.size)
        assertEquals("screen_off", Json.parseToJsonElement(states[0].metadataJson).jsonObject["state"]!!.jsonPrimitive.content)
        assertEquals("power_manager_reconcile", Json.parseToJsonElement(states[0].metadataJson).jsonObject["reason"]!!.jsonPrimitive.content)
        assertEquals("locked", Json.parseToJsonElement(states[1].metadataJson).jsonObject["state"]!!.jsonPrimitive.content)
        assertEquals("keyguard_reconcile", Json.parseToJsonElement(states[1].metadataJson).jsonObject["reason"]!!.jsonPrimitive.content)

        // Second run while still asleep/locked must be completely idempotent.
        val out2 = UsageEventReducer.reduce(
            windowStartMs = 120_000L,
            windowEndMs = 180_000L,
            rawEvents = emptyList(),
            initialState = out1.nextState,
            privacyRuleLookup = { pkg, _ -> PrivacyDefaults.classify(pkg).mode },
            labelResolver = { "Reddit" },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { "sid_pm2" },
            trigger = "periodic_work",
            isInteractiveNow = false,
            isLockedNow = true,
        )
        assertTrue(out2.drafts.none { it.kind == "screen_state" })
    }

    @Test
    fun bareActivityPauseUsesActivityPauseWhileImmediateSwitchUsesAppSwitch() {
        val out = UsageEventReducer.reduce(
            windowStartMs = 0L,
            windowEndMs = 150_000L,
            rawEvents = listOf(
                RawUsageEvent(10_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.sec.android.app.camera"),
                RawUsageEvent(20_000L, UsageEventTypes.ACTIVITY_PAUSED, "com.sec.android.app.camera"),
                RawUsageEvent(90_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.sec.android.app.launcher"),
                RawUsageEvent(100_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.sec.android.app.camera"),
                RawUsageEvent(110_000L, UsageEventTypes.ACTIVITY_PAUSED, "com.sec.android.app.camera"),
                RawUsageEvent(110_400L, UsageEventTypes.ACTIVITY_RESUMED, "com.sec.android.gallery3d"),
            ),
            initialState = ReducerCarryState(),
            privacyRuleLookup = { _, _ -> PrivacyMode.VISIBLE },
            labelResolver = { pkg -> pkg.substringAfterLast('.') },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { ts -> "sid_$ts" },
            trigger = "periodic_work",
        )
        val sessions = out.drafts.filter { it.kind == "screen_session" }
        assertEquals(4, sessions.size)
        val barePauseReason = Json.parseToJsonElement(sessions[0].metadataJson).jsonObject["closed_reason"]!!.jsonPrimitive.content
        assertEquals("activity_pause", barePauseReason)
        val switchReason = Json.parseToJsonElement(sessions[2].metadataJson).jsonObject["closed_reason"]!!.jsonPrimitive.content
        assertEquals("app_switch", switchReason)
    }

    @Test
    fun appCategoryMappingAndPrivateMaskingInScreenSessions() {
        assertEquals("game", PrivacyDefaults.mapAndroidCategory(android.content.pm.ApplicationInfo.CATEGORY_GAME))
        assertEquals("social", PrivacyDefaults.mapAndroidCategory(android.content.pm.ApplicationInfo.CATEGORY_SOCIAL))
        assertEquals("video", PrivacyDefaults.mapAndroidCategory(android.content.pm.ApplicationInfo.CATEGORY_VIDEO))
        assertEquals("productivity", PrivacyDefaults.mapAndroidCategory(android.content.pm.ApplicationInfo.CATEGORY_PRODUCTIVITY))
        assertEquals("app", PrivacyDefaults.mapAndroidCategory(android.content.pm.ApplicationInfo.CATEGORY_UNDEFINED))

        val out = UsageEventReducer.reduce(
            windowStartMs = 0L,
            windowEndMs = 120_000L,
            rawEvents = listOf(
                RawUsageEvent(10_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.youtube.android"),
                RawUsageEvent(40_000L, UsageEventTypes.ACTIVITY_RESUMED, "com.whatsapp"),
                RawUsageEvent(80_000L, UsageEventTypes.SCREEN_NON_INTERACTIVE, "android"),
            ),
            initialState = ReducerCarryState(),
            privacyRuleLookup = { pkg, _ -> PrivacyDefaults.classify(pkg).mode },
            labelResolver = { pkg -> if (pkg.contains("youtube")) "YouTube" else "WhatsApp" },
            categoryResolver = { pkg -> if (pkg.contains("youtube")) "video" else "social" },
            tzOffsetProvider = { 19800 },
            sessionIdFactory = { ts -> "sid_$ts" },
            trigger = "periodic_work",
        )
        val sessions = out.drafts.filter { it.kind == "screen_session" }
        assertEquals(2, sessions.size)
        val ytMeta = Json.parseToJsonElement(sessions[0].metadataJson).jsonObject
        assertEquals("video", ytMeta["category"]!!.jsonPrimitive.content)
        val waMeta = Json.parseToJsonElement(sessions[1].metadataJson).jsonObject
        assertEquals("(private)", waMeta["package"]!!.jsonPrimitive.content)
        assertEquals("private", waMeta["category"]!!.jsonPrimitive.content)
    }

    @Test
    fun batterySampleDraftSerializesContextFlags() {
        val reading = com.personaltelemetry.collector.health.BatteryReading(
            batteryPct = 78,
            isCharging = true,
            chargeSource = "ac",
            dndActive = true,
            ringerMode = "vibrate",
            brightnessPct = 42,
            btAudioConnected = true,
            netTransport = "wifi",
        )
        val draft = com.personaltelemetry.collector.health.BatterySamplePolicy.toDraft(
            reading = reading,
            nowMs = 1_796_581_800_000L,
            tzOffsetSecs = 19800,
        )
        assertEquals("battery_sample", draft.kind)
        val meta = Json.parseToJsonElement(draft.metadataJson).jsonObject
        assertEquals("true", meta["dnd_active"]!!.jsonPrimitive.content)
        assertEquals("vibrate", meta["ringer_mode"]!!.jsonPrimitive.content)
        assertEquals("42", meta["brightness_pct"]!!.jsonPrimitive.content)
        assertEquals("true", meta["bt_audio_connected"]!!.jsonPrimitive.content)
        assertEquals("wifi", meta["net_transport"]!!.jsonPrimitive.content)
    }

    @Test
    fun healthSummaryReducerEmitsChangedDaysAndSkipsUnchanged() {
        val day1 = com.personaltelemetry.collector.health.DayHealthSummary(
            dayStartUtcMs = 1_796_500_000_000L,
            dayObservedEndUtcMs = 1_796_586_400_000L,
            distanceMeters = 3420.5,
            activeKcal = 245.0,
            exerciseMins = 32,
            exerciseType = "walking",
            sleepMins = 410,
            originPackages = setOf("com.sec.android.app.shealth"),
        )
        val first = com.personaltelemetry.collector.health.HealthSummaryReducer.toDailySummaryDrafts(
            days = listOf(day1),
            existingFingerprints = emptyMap(),
            tzOffsetProvider = { 19800 },
        )
        assertEquals(1, first.drafts.size)
        assertEquals("health_summary", first.drafts[0].kind)
        val meta = Json.parseToJsonElement(first.drafts[0].metadataJson).jsonObject
        assertEquals("3420.5", meta["distance_m"]!!.jsonPrimitive.content)
        assertEquals("245.0", meta["active_kcal"]!!.jsonPrimitive.content)
        assertEquals("32", meta["exercise_mins"]!!.jsonPrimitive.content)
        assertEquals("walking", meta["exercise_type"]!!.jsonPrimitive.content)
        assertEquals("410", meta["hc_sleep_mins"]!!.jsonPrimitive.content)

        val second = com.personaltelemetry.collector.health.HealthSummaryReducer.toDailySummaryDrafts(
            days = listOf(day1),
            existingFingerprints = first.updatedFingerprints,
            tzOffsetProvider = { 19800 },
        )
        assertEquals(0, second.drafts.size)
    }
}
