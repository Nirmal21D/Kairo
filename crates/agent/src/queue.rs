use std::{path::Path, str::FromStr, time::Duration};

use serde_json::Value;
use sqlx::{
    FromRow, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use telemetry_core::{IngestBatchRequest, IngestEvent};
use ulid::Ulid;

use crate::sampler::PendingEvent;

/// Startup metadata loaded from `agent_state` before marking the current run active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorAgentState {
    pub is_first_run: bool,
    pub previous_clean_exit: bool,
    pub previous_uptime_ms: Option<u64>,
    pub previous_wall_ms: Option<i64>,
}

#[derive(Debug, FromRow)]
struct AgentStateRow {
    epoch: String,
    clean_exit: i64,
    last_uptime_ms: Option<i64>,
    last_wall_ms: Option<i64>,
}

/// Local SQLite store-and-forward queue with persistent install `epoch` and monotonic `seq`.
#[derive(Clone)]
pub struct LocalQueue {
    pool: SqlitePool,
    epoch: String,
    prior_state: PriorAgentState,
}

impl LocalQueue {
    /// Opens (or initializes) the local agent buffer DB, reads prior exit/boot state,
    /// and marks the current run as active (`clean_exit = 0`).
    pub async fn open(db_path: &Path) -> Result<Self, sqlx::Error> {
        if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(sqlx::Error::Io)?;
        }

        let db_url = format!("sqlite://{}", db_path.display());
        let options = SqliteConnectOptions::from_str(&db_url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(3)
            .connect_with(options)
            .await?;

        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS agent_state (
                id             INTEGER PRIMARY KEY CHECK (id = 1),
                epoch          TEXT NOT NULL,
                next_seq       INTEGER NOT NULL CHECK (next_seq >= 1),
                clean_exit     INTEGER NOT NULL DEFAULT 1,
                last_uptime_ms INTEGER,
                last_wall_ms   INTEGER
            );
            CREATE TABLE IF NOT EXISTS outbound_queue (
                seq            INTEGER PRIMARY KEY,
                event_json     TEXT NOT NULL,
                created_utc_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS quarantine (
                seq            INTEGER PRIMARY KEY,
                event_json     TEXT NOT NULL,
                reason         TEXT NOT NULL,
                quarantined_ms INTEGER NOT NULL
            );",
        )
        .execute(&pool)
        .await?;

        // Upgrade older agent-buffer.db files non-destructively if new columns are missing.
        ensure_agent_state_columns(&pool).await?;

        let existing: Option<AgentStateRow> = sqlx::query_as(
            "SELECT epoch, clean_exit, last_uptime_ms, last_wall_ms FROM agent_state WHERE id = 1;",
        )
        .fetch_optional(&pool)
        .await?;

        let (epoch, prior_state) = if let Some(row) = existing {
            let prior = PriorAgentState {
                is_first_run: false,
                previous_clean_exit: row.clean_exit != 0,
                previous_uptime_ms: row.last_uptime_ms.and_then(|v| u64::try_from(v).ok()),
                previous_wall_ms: row.last_wall_ms,
            };
            sqlx::query("UPDATE agent_state SET clean_exit = 0 WHERE id = 1;")
                .execute(&pool)
                .await?;
            (row.epoch, prior)
        } else {
            let new_epoch = Ulid::new().to_string();
            sqlx::query(
                "INSERT INTO agent_state (id, epoch, next_seq, clean_exit) VALUES (1, ?, 1, 0);",
            )
            .bind(&new_epoch)
            .execute(&pool)
            .await?;
            (
                new_epoch,
                PriorAgentState {
                    is_first_run: true,
                    previous_clean_exit: true,
                    previous_uptime_ms: None,
                    previous_wall_ms: None,
                },
            )
        };

        Ok(Self {
            pool,
            epoch,
            prior_state,
        })
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn prior_state(&self) -> &PriorAgentState {
        &self.prior_state
    }

    /// Assigns monotonic `seq` values and persists a batch atomically to `outbound_queue`.
    pub async fn enqueue_batch(
        &self,
        events: &[PendingEvent],
        now_utc_ms: i64,
        uptime_ms: u64,
    ) -> Result<Vec<i64>, sqlx::Error> {
        if events.is_empty() {
            return Ok(Vec::new());
        }

        let mut tx = self.pool.begin().await?;
        let (mut next_seq,): (i64,) =
            sqlx::query_as("SELECT next_seq FROM agent_state WHERE id = 1;")
                .fetch_one(&mut *tx)
                .await?;

        let mut assigned = Vec::with_capacity(events.len());
        for ev in events {
            let ingest = ev.into_ingest_event(next_seq);
            let json = serde_json::to_string(&ingest).map_err(|e| {
                sqlx::Error::Protocol(format!("failed to serialize queued event: {e}"))
            })?;

            sqlx::query(
                "INSERT INTO outbound_queue (seq, event_json, created_utc_ms) VALUES (?, ?, ?);",
            )
            .bind(next_seq)
            .bind(json)
            .bind(now_utc_ms)
            .execute(&mut *tx)
            .await?;

            assigned.push(next_seq);
            next_seq += 1;
        }

        sqlx::query(
            "UPDATE agent_state SET next_seq = ?, last_uptime_ms = ?, last_wall_ms = ? WHERE id = 1;",
        )
        .bind(next_seq)
        .bind(i64::try_from(uptime_ms).unwrap_or(i64::MAX))
        .bind(now_utc_ms)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(assigned)
    }

    /// Records a clean exit (`clean_exit = 1`) along with the final uptime and timestamp.
    pub async fn mark_clean_exit(
        &self,
        now_utc_ms: i64,
        uptime_ms: u64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE agent_state SET clean_exit = 1, last_uptime_ms = ?, last_wall_ms = ? WHERE id = 1;",
        )
        .bind(i64::try_from(uptime_ms).unwrap_or(i64::MAX))
        .bind(now_utc_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Peeks up to `limit` oldest queued events ready for upload.
    pub async fn peek_batch(&self, limit: usize) -> Result<Option<IngestBatchRequest>, sqlx::Error> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT event_json FROM outbound_queue ORDER BY seq ASC LIMIT ?;",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(None);
        }

        let mut events = Vec::with_capacity(rows.len());
        for (raw,) in rows {
            let parsed: IngestEvent = serde_json::from_str(&raw).map_err(|e| {
                sqlx::Error::Protocol(format!("corrupt queued event JSON: {e}"))
            })?;
            let _ = Value::from(parsed.seq);
            events.push(parsed);
        }

        Ok(Some(IngestBatchRequest {
            epoch: self.epoch.clone(),
            events,
        }))
    }

    /// Deletes events confirmed stored by the server (`seq <= highest_confirmed_seq`).
    pub async fn prune_through(&self, highest_confirmed_seq: i64) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM outbound_queue WHERE seq <= ?;")
            .bind(highest_confirmed_seq)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    /// Moves a permanently rejected event (e.g., HTTP 400) out of `outbound_queue`
    /// into `quarantine` so it never blocks valid events behind it.
    pub async fn quarantine_event(
        &self,
        seq: i64,
        reason: &str,
        now_utc_ms: i64,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let row: Option<(String,)> =
            sqlx::query_as("SELECT event_json FROM outbound_queue WHERE seq = ?;")
                .bind(seq)
                .fetch_optional(&mut *tx)
                .await?;

        let Some((event_json,)) = row else {
            tx.commit().await?;
            return Ok(false);
        };

        sqlx::query(
            "INSERT INTO quarantine (seq, event_json, reason, quarantined_ms)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(seq) DO UPDATE SET
                reason = excluded.reason,
                quarantined_ms = excluded.quarantined_ms;",
        )
        .bind(seq)
        .bind(event_json)
        .bind(reason)
        .bind(now_utc_ms)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM outbound_queue WHERE seq = ?;")
            .bind(seq)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(true)
    }

    #[allow(dead_code)]
    pub async fn quarantine_count(&self) -> Result<i64, sqlx::Error> {
        let (cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM quarantine;")
            .fetch_one(&self.pool)
            .await?;
        Ok(cnt)
    }

    pub async fn pending_count(&self) -> Result<i64, sqlx::Error> {
        let (cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM outbound_queue;")
            .fetch_one(&self.pool)
            .await?;
        Ok(cnt)
    }

    pub async fn close(self) {
        self.pool.close().await;
    }
}

async fn ensure_agent_state_columns(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let cols: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_table_info('agent_state');")
            .fetch_all(pool)
            .await?;
    let names: Vec<&str> = cols.iter().map(|(n,)| n.as_str()).collect();

    if !names.contains(&"clean_exit") {
        sqlx::query("ALTER TABLE agent_state ADD COLUMN clean_exit INTEGER NOT NULL DEFAULT 1;")
            .execute(pool)
            .await?;
    }
    if !names.contains(&"last_uptime_ms") {
        sqlx::query("ALTER TABLE agent_state ADD COLUMN last_uptime_ms INTEGER;")
            .execute(pool)
            .await?;
    }
    if !names.contains(&"last_wall_ms") {
        sqlx::query("ALTER TABLE agent_state ADD COLUMN last_wall_ms INTEGER;")
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, json};

    fn sample_pending(app: &str, start: i64) -> PendingEvent {
        let mut metadata = Map::new();
        metadata.insert("app".to_owned(), json!(app));
        PendingEvent {
            source: "laptop".to_owned(),
            kind: "app_focus".to_owned(),
            start_utc_ms: start,
            end_utc_ms: start + 5000,
            tz_offset_secs: 19800,
            value: Some(5.0),
            metadata,
        }
    }

    #[tokio::test]
    async fn queue_persists_epoch_and_seq_across_restarts_and_tracks_clean_vs_unclean_exit() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_agent_queue_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        // Run 1: first run ever, enqueues events, closes WITHOUT calling mark_clean_exit (crash/kill).
        let q1 = LocalQueue::open(&path).await.unwrap();
        assert!(q1.prior_state().is_first_run);
        let epoch1 = q1.epoch().to_owned();
        let seqs = q1
            .enqueue_batch(
                &[sample_pending("code.exe", 1000), sample_pending("wezterm.exe", 6000)],
                6000,
                50_000,
            )
            .await
            .unwrap();
        assert_eq!(seqs, vec![1, 2]);
        q1.close().await;

        // Run 2: detects previous_clean_exit == false (unclean exit), then calls mark_clean_exit.
        let q2 = LocalQueue::open(&path).await.unwrap();
        assert_eq!(q2.epoch(), epoch1);
        assert!(!q2.prior_state().is_first_run);
        assert!(!q2.prior_state().previous_clean_exit);
        assert_eq!(q2.prior_state().previous_uptime_ms, Some(50_000));
        assert_eq!(q2.prior_state().previous_wall_ms, Some(6000));

        let seqs2 = q2
            .enqueue_batch(&[sample_pending("firefox.exe", 11000)], 11000, 55_000)
            .await
            .unwrap();
        assert_eq!(seqs2, vec![3]);
        assert_eq!(q2.pending_count().await.unwrap(), 3);

        let batch = q2.peek_batch(2).await.unwrap().unwrap();
        assert_eq!(batch.events.len(), 2);
        assert_eq!(batch.events[0].seq, 1);
        assert_eq!(batch.events[1].seq, 2);

        let deleted = q2.prune_through(2).await.unwrap();
        assert_eq!(deleted, 2);
        assert_eq!(q2.pending_count().await.unwrap(), 1);

        q2.mark_clean_exit(12_000, 56_000).await.unwrap();
        q2.close().await;

        // Run 3: sees previous_clean_exit == true!
        let q3 = LocalQueue::open(&path).await.unwrap();
        assert!(q3.prior_state().previous_clean_exit);
        assert_eq!(q3.prior_state().previous_uptime_ms, Some(56_000));
        q3.close().await;

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
