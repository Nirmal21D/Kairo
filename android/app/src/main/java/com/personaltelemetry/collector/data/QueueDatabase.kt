package com.personaltelemetry.collector.data

import android.content.Context
import androidx.room.ColumnInfo
import androidx.room.Dao
import androidx.room.Database
import androidx.room.Entity
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.PrimaryKey
import androidx.room.Query
import androidx.room.Room
import androidx.room.RoomDatabase
import androidx.room.Transaction
import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase
import kotlinx.coroutines.flow.Flow

@Entity(tableName = "agent_state")
data class AgentStateEntity(
    @PrimaryKey val id: Int = 1,
    val epoch: String,
    @ColumnInfo(name = "next_seq") val nextSeq: Long,
    @ColumnInfo(name = "last_usage_cursor_ms") val lastUsageCursorMs: Long,
    @ColumnInfo(name = "is_paused") val isPaused: Boolean = false,
    @ColumnInfo(name = "active_package") val activePackage: String? = null,
    @ColumnInfo(name = "active_app_label") val activeAppLabel: String? = null,
    @ColumnInfo(name = "active_start_ms") val activeStartMs: Long? = null,
    @ColumnInfo(name = "active_session_id") val activeSessionId: String? = null,
    @ColumnInfo(name = "last_screen_state") val lastScreenState: String? = null,
)

@Entity(tableName = "outbound_events")
data class OutboundEventEntity(
    @PrimaryKey val seq: Long,
    val source: String,
    val kind: String,
    @ColumnInfo(name = "start_utc_ms") val startUtcMs: Long,
    @ColumnInfo(name = "end_utc_ms") val endUtcMs: Long,
    @ColumnInfo(name = "tz_offset_secs") val tzOffsetSecs: Int,
    val value: Double?,
    @ColumnInfo(name = "metadata_json") val metadataJson: String,
    @ColumnInfo(name = "created_at_ms") val createdAtMs: Long,
)

@Entity(tableName = "quarantined_events")
data class QuarantinedEventEntity(
    @PrimaryKey(autoGenerate = true) val id: Long = 0,
    val seq: Long,
    val reason: String,
    @ColumnInfo(name = "http_status") val httpStatus: Int,
    @ColumnInfo(name = "raw_json") val rawJson: String,
    @ColumnInfo(name = "quarantined_at_ms") val quarantinedAtMs: Long,
)

@Entity(tableName = "app_privacy_rules")
data class AppPrivacyRuleEntity(
    @PrimaryKey @ColumnInfo(name = "package_name") val packageName: String,
    @ColumnInfo(name = "app_label") val appLabel: String,
    val mode: String,
    @ColumnInfo(name = "auto_reason") val autoReason: String?,
    @ColumnInfo(name = "is_system_app") val isSystemApp: Boolean,
    @ColumnInfo(name = "user_edited") val userEdited: Boolean = false,
    @ColumnInfo(name = "updated_at_ms") val updatedAtMs: Long,
)

@Entity(tableName = "step_bucket_states")
data class StepBucketStateEntity(
    @PrimaryKey @ColumnInfo(name = "bucket_start_ms") val bucketStartMs: Long,
    @ColumnInfo(name = "emitted_through_ms") val emittedThroughMs: Long,
    @ColumnInfo(name = "emitted_steps") val emittedSteps: Long,
)

data class EventDraft(
    val source: String = "phone",
    val kind: String,
    val startUtcMs: Long,
    val endUtcMs: Long,
    val tzOffsetSecs: Int,
    val value: Double? = null,
    val metadataJson: String = "{}",
)

@Dao
interface QueueDao {
    @Query("SELECT * FROM agent_state WHERE id = 1")
    suspend fun getState(): AgentStateEntity?

    @Query("SELECT * FROM agent_state WHERE id = 1")
    fun observeState(): Flow<AgentStateEntity?>

    @Insert(onConflict = OnConflictStrategy.IGNORE)
    suspend fun insertStateIfAbsent(state: AgentStateEntity)

    @Query("UPDATE agent_state SET next_seq = :nextSeq WHERE id = 1")
    suspend fun updateNextSeq(nextSeq: Long)

    @Query(
        """
        UPDATE agent_state
        SET next_seq = :nextSeq,
            last_usage_cursor_ms = :cursorMs,
            active_package = :activePackage,
            active_app_label = :activeAppLabel,
            active_start_ms = :activeStartMs,
            active_session_id = :activeSessionId,
            last_screen_state = :lastScreenState
        WHERE id = 1
        """,
    )
    suspend fun updateUsageState(
        nextSeq: Long,
        cursorMs: Long,
        activePackage: String?,
        activeAppLabel: String?,
        activeStartMs: Long?,
        activeSessionId: String?,
        lastScreenState: String?,
    )

    @Query(
        """
        UPDATE agent_state
        SET is_paused = :paused,
            active_package = NULL,
            active_app_label = NULL,
            active_start_ms = NULL,
            active_session_id = NULL
        WHERE id = 1
        """,
    )
    suspend fun updatePausedAndClearActive(paused: Boolean)

    @Query("UPDATE agent_state SET last_usage_cursor_ms = :cursorMs WHERE id = 1")
    suspend fun updateUsageCursor(cursorMs: Long)

    @Query("SELECT * FROM outbound_events ORDER BY seq ASC LIMIT :limit")
    suspend fun fetchBatch(limit: Int = 200): List<OutboundEventEntity>

    @Insert
    suspend fun insertOutbound(events: List<OutboundEventEntity>)

    @Query("DELETE FROM outbound_events WHERE seq <= :highestConfirmedSeq")
    suspend fun deleteConfirmedUpTo(highestConfirmedSeq: Long)

    @Query("DELETE FROM outbound_events WHERE seq = :seq")
    suspend fun deleteBySeq(seq: Long)

    @Query("SELECT COUNT(*) FROM outbound_events")
    fun observePendingCount(): Flow<Int>

    @Query("SELECT COUNT(*) FROM outbound_events")
    suspend fun pendingCount(): Int

    @Insert
    suspend fun insertQuarantined(entry: QuarantinedEventEntity)

    @Query("SELECT COUNT(*) FROM quarantined_events")
    fun observeQuarantinedCount(): Flow<Int>

    @Query("SELECT * FROM quarantined_events ORDER BY quarantined_at_ms DESC LIMIT 20")
    fun observeRecentQuarantined(): Flow<List<QuarantinedEventEntity>>

    @Query("SELECT * FROM app_privacy_rules ORDER BY LOWER(app_label) ASC, LOWER(package_name) ASC")
    fun observePrivacyRules(): Flow<List<AppPrivacyRuleEntity>>

    @Query("SELECT * FROM app_privacy_rules")
    suspend fun getAllPrivacyRules(): List<AppPrivacyRuleEntity>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsertPrivacyRules(rules: List<AppPrivacyRuleEntity>)

    @Query(
        "UPDATE app_privacy_rules SET mode = :mode, user_edited = 1, updated_at_ms = :nowMs WHERE package_name = :packageName",
    )
    suspend fun updatePrivacyMode(packageName: String, mode: String, nowMs: Long = System.currentTimeMillis())

    @Query("SELECT * FROM step_bucket_states WHERE bucket_start_ms >= :minBucketStartMs")
    suspend fun getStepBucketStates(minBucketStartMs: Long): List<StepBucketStateEntity>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsertStepBucketStates(states: List<StepBucketStateEntity>)

    @Query("DELETE FROM step_bucket_states WHERE bucket_start_ms < :cutoffMs")
    suspend fun pruneStepBucketStatesBefore(cutoffMs: Long)

    @Transaction
    suspend fun ensureInitialized(nowMs: Long = System.currentTimeMillis()): AgentStateEntity {
        val existing = getState()
        if (existing != null) return existing
        val initial = AgentStateEntity(
            id = 1,
            epoch = UlidGenerator.newUlid(nowMs),
            nextSeq = 1L,
            lastUsageCursorMs = nowMs,
            isPaused = false,
        )
        insertStateIfAbsent(initial)
        return getState() ?: initial
    }

    @Transaction
    suspend fun enqueueEvents(
        drafts: List<EventDraft>,
        nowMs: Long = System.currentTimeMillis(),
    ): List<OutboundEventEntity> {
        if (drafts.isEmpty()) return emptyList()
        val state = ensureInitialized(nowMs)
        var seq = state.nextSeq
        val entities = drafts.map { d ->
            val currentSeq = seq++
            OutboundEventEntity(
                seq = currentSeq,
                source = d.source,
                kind = d.kind,
                startUtcMs = d.startUtcMs,
                endUtcMs = d.endUtcMs,
                tzOffsetSecs = d.tzOffsetSecs,
                value = d.value,
                metadataJson = d.metadataJson,
                createdAtMs = nowMs,
            )
        }
        insertOutbound(entities)
        updateNextSeq(seq)
        return entities
    }

    @Transaction
    suspend fun commitUsageRun(
        drafts: List<EventDraft>,
        cursorMs: Long,
        activePackage: String?,
        activeAppLabel: String?,
        activeStartMs: Long?,
        activeSessionId: String?,
        lastScreenState: String?,
        nowMs: Long = System.currentTimeMillis(),
    ): List<OutboundEventEntity> {
        val state = ensureInitialized(nowMs)
        var seq = state.nextSeq
        val entities = if (drafts.isEmpty()) {
            emptyList()
        } else {
            val built = drafts.map { d ->
                val currentSeq = seq++
                OutboundEventEntity(
                    seq = currentSeq,
                    source = d.source,
                    kind = d.kind,
                    startUtcMs = d.startUtcMs,
                    endUtcMs = d.endUtcMs,
                    tzOffsetSecs = d.tzOffsetSecs,
                    value = d.value,
                    metadataJson = d.metadataJson,
                    createdAtMs = nowMs,
                )
            }
            insertOutbound(built)
            built
        }
        updateUsageState(
            nextSeq = seq,
            cursorMs = cursorMs,
            activePackage = activePackage,
            activeAppLabel = activeAppLabel,
            activeStartMs = activeStartMs,
            activeSessionId = activeSessionId,
            lastScreenState = lastScreenState,
        )
        return entities
    }

    @Transaction
    suspend fun quarantineEvent(
        event: OutboundEventEntity,
        httpStatus: Int,
        reason: String,
        rawJson: String,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        insertQuarantined(
            QuarantinedEventEntity(
                seq = event.seq,
                reason = reason,
                httpStatus = httpStatus,
                rawJson = rawJson,
                quarantinedAtMs = nowMs,
            ),
        )
        deleteBySeq(event.seq)
    }

    @Transaction
    suspend fun syncDiscoveredApps(
        scanned: List<ScannedAppInfo>,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        val existingByPkg = getAllPrivacyRules().associateBy { it.packageName }
        val toUpsert = ArrayList<AppPrivacyRuleEntity>(scanned.size)
        for (app in scanned) {
            val existing = existingByPkg[app.packageName]
            if (existing == null) {
                val decision = PrivacyDefaults.classify(app.packageName, app.appLabel)
                toUpsert += AppPrivacyRuleEntity(
                    packageName = app.packageName,
                    appLabel = app.appLabel,
                    mode = decision.mode.storageKey,
                    autoReason = decision.reason,
                    isSystemApp = app.isSystemApp,
                    userEdited = false,
                    updatedAtMs = nowMs,
                )
            } else if (existing.appLabel != app.appLabel || existing.isSystemApp != app.isSystemApp) {
                // Keep user/existing mode intact; refresh display label if updated.
                toUpsert += existing.copy(
                    appLabel = app.appLabel,
                    isSystemApp = app.isSystemApp,
                    updatedAtMs = nowMs,
                )
            }
        }
        if (toUpsert.isNotEmpty()) {
            upsertPrivacyRules(toUpsert)
        }
    }
}

@Database(
    entities = [
        AgentStateEntity::class,
        OutboundEventEntity::class,
        QuarantinedEventEntity::class,
        AppPrivacyRuleEntity::class,
        StepBucketStateEntity::class,
    ],
    version = 3,
    exportSchema = false,
)
abstract class QueueDatabase : RoomDatabase() {
    abstract fun queueDao(): QueueDao

    companion object {
        val MIGRATION_1_2 = object : Migration(1, 2) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE agent_state ADD COLUMN active_package TEXT")
                db.execSQL("ALTER TABLE agent_state ADD COLUMN active_app_label TEXT")
                db.execSQL("ALTER TABLE agent_state ADD COLUMN active_start_ms INTEGER")
                db.execSQL("ALTER TABLE agent_state ADD COLUMN active_session_id TEXT")
                db.execSQL("ALTER TABLE agent_state ADD COLUMN last_screen_state TEXT")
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
            }
        }

        val MIGRATION_2_3 = object : Migration(2, 3) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    """
                    CREATE TABLE IF NOT EXISTS step_bucket_states (
                        bucket_start_ms INTEGER NOT NULL PRIMARY KEY,
                        emitted_through_ms INTEGER NOT NULL,
                        emitted_steps INTEGER NOT NULL
                    )
                    """.trimIndent(),
                )
            }
        }

        fun build(context: Context): QueueDatabase =
            Room.databaseBuilder(
                context.applicationContext,
                QueueDatabase::class.java,
                "telemetry_queue.db",
            )
                .addMigrations(MIGRATION_1_2, MIGRATION_2_3)
                .build()
    }
}
