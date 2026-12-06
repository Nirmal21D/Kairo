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
import kotlinx.coroutines.flow.Flow

@Entity(tableName = "agent_state")
data class AgentStateEntity(
    @PrimaryKey val id: Int = 1,
    val epoch: String,
    @ColumnInfo(name = "next_seq") val nextSeq: Long,
    @ColumnInfo(name = "last_usage_cursor_ms") val lastUsageCursorMs: Long,
    @ColumnInfo(name = "is_paused") val isPaused: Boolean = false,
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
}

@Database(
    entities = [
        AgentStateEntity::class,
        OutboundEventEntity::class,
        QuarantinedEventEntity::class,
    ],
    version = 1,
    exportSchema = false,
)
abstract class QueueDatabase : RoomDatabase() {
    abstract fun queueDao(): QueueDao

    companion object {
        fun build(context: Context): QueueDatabase =
            Room.databaseBuilder(
                context.applicationContext,
                QueueDatabase::class.java,
                "telemetry_queue.db",
            ).build()
    }
}
