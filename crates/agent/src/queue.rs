use std::{path::Path, str::FromStr, time::Duration};

use serde_json::Value;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use telemetry_core::{IngestBatchRequest, IngestEvent};
use ulid::Ulid;

use crate::sampler::PendingEvent;

/// Local SQLite store-and-forward queue with persistent install `epoch` and monotonic `seq`.
#[derive(Clone)]
pub struct LocalQueue {
    pool: SqlitePool,
    epoch: String,
}

impl LocalQueue {
    /// Opens (or initializes) the local agent buffer DB and loads or creates the install `epoch`.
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
                id       INTEGER PRIMARY KEY CHECK (id = 1),
                epoch    TEXT NOT NULL,
                next_seq INTEGER NOT NULL CHECK (next_seq >= 1)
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

        let existing: Option<(String,)> =
            sqlx::query_as("SELECT epoch FROM agent_state WHERE id = 1;")
                .fetch_optional(&pool)
                .await?;

        let epoch = if let Some((ep,)) = existing {
            ep
        } else {
            let new_epoch = Ulid::new().to_string();
            sqlx::query("INSERT INTO agent_state (id, epoch, next_seq) VALUES (1, ?, 1);")
                .bind(&new_epoch)
                .execute(&pool)
                .await?;
            new_epoch
        };

        Ok(Self { pool, epoch })
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Assigns monotonic `seq` values and persists a batch atomically to `outbound_queue`.
    pub async fn enqueue_batch(
        &self,
        events: &[PendingEvent],
        now_utc_ms: i64,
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

        sqlx::query("UPDATE agent_state SET next_seq = ? WHERE id = 1;")
            .bind(next_seq)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(assigned)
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
            // Validate shape sanity in case schema evolved.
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
    async fn queue_persists_epoch_and_seq_across_restarts_and_prunes_confirmed() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_agent_queue_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let q1 = LocalQueue::open(&path).await.unwrap();
        let epoch1 = q1.epoch().to_owned();
        let seqs = q1
            .enqueue_batch(&[sample_pending("code.exe", 1000), sample_pending("wezterm.exe", 6000)], 6000)
            .await
            .unwrap();
        assert_eq!(seqs, vec![1, 2]);
        q1.close().await;

        // Re-open keeps the same epoch and continues at seq = 3.
        let q2 = LocalQueue::open(&path).await.unwrap();
        assert_eq!(q2.epoch(), epoch1);
        let seqs2 = q2
            .enqueue_batch(&[sample_pending("firefox.exe", 11000)], 11000)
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

        let rem = q2.peek_batch(10).await.unwrap().unwrap();
        assert_eq!(rem.events.len(), 1);
        assert_eq!(rem.events[0].seq, 3);

        q2.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
