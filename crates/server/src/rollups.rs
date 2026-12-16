use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::watch;

use crate::devices;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
const RETENTION_CONNECTOR: &str = "__system_retention";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneReport {
    pub dry_run: bool,
    pub older_than_days: i64,
    pub cutoff_utc_ms: i64,
    pub matching_events: u64,
    pub deleted_events: u64,
    pub deleted_raw_events: u64,
    pub rollup_rows_preserved: u64,
}

async fn load_pruned_before_ms(pool: &SqlitePool) -> Result<Option<i64>, sqlx::Error> {
    let row: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT cursor FROM connector_state WHERE connector = ?;",
    )
    .bind(RETENTION_CONNECTOR)
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(c,)| c).and_then(|s| s.trim().parse::<i64>().ok()))
}

/// Rebuilds hourly and daily rollups into `event_rollups` from `events`, preserving any
/// historical `system_sample` rollup buckets older than the pruning watermark.
pub async fn rebuild_rollups(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let now_ms = devices::now_utc_ms();
    let pruned_before = load_pruned_before_ms(pool).await?;
    let mut tx = pool.begin().await?;

    if let Some(cutoff) = pruned_before {
        sqlx::query(
            "DELETE FROM event_rollups WHERE NOT (kind = 'system_sample' AND bucket_start_utc_ms < ?);",
        )
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query("DELETE FROM event_rollups;")
            .execute(&mut *tx)
            .await?;
    }

    let mut total_rows = 0u64;
    for (granularity, bucket_ms) in [("hour", HOUR_MS), ("day", DAY_MS)] {
        let mut q = String::from(
            "INSERT INTO event_rollups (
                bucket_start_utc_ms, granularity, device_id, source, kind, subject,
                event_count, total_duration_ms, avg_value, min_value, max_value, updated_at_utc_ms
             )
             SELECT
                (start_utc_ms / ?) * ? AS bucket_start_utc_ms,
                ? AS granularity,
                COALESCE(device_id, '') AS device_id,
                source,
                kind,
                CASE kind
                    WHEN 'app_focus' THEN COALESCE(json_extract(metadata, '$.app'), '')
                    WHEN 'screen_session' THEN COALESCE(
                        NULLIF(json_extract(metadata, '$.package'), ''),
                        json_extract(metadata, '$.app'),
                        ''
                    )
                    WHEN 'screen_state' THEN COALESCE(json_extract(metadata, '$.state'), '')
                    WHEN 'listen' THEN COALESCE(json_extract(metadata, '$.artist_name'), '')
                    WHEN 'device_lifecycle' THEN COALESCE(json_extract(metadata, '$.state'), '')
                    WHEN 'steps' THEN COALESCE(json_extract(metadata, '$.origin_package'), '')
                    WHEN 'notification_summary' THEN COALESCE(json_extract(metadata, '$.package'), json_extract(metadata, '$.app'), '')
                    WHEN 'battery_sample' THEN COALESCE(json_extract(metadata, '$.charge_source'), '')
                    ELSE ''
                END AS subject,
                COUNT(*) AS event_count,
                SUM(MAX(0, end_utc_ms - start_utc_ms)) AS total_duration_ms,
                AVG(value) AS avg_value,
                MIN(value) AS min_value,
                MAX(value) AS max_value,
                ? AS updated_at_utc_ms
             FROM events ",
        );
        if pruned_before.is_some() {
            q.push_str("WHERE NOT (kind = 'system_sample' AND start_utc_ms < ?) ");
        }
        q.push_str("GROUP BY bucket_start_utc_ms, granularity, COALESCE(device_id, ''), source, kind, subject;");

        let mut query = sqlx::query(&q)
            .bind(bucket_ms)
            .bind(bucket_ms)
            .bind(granularity)
            .bind(now_ms);
        if let Some(cutoff) = pruned_before {
            query = query.bind(cutoff);
        }
        let res = query.execute(&mut *tx).await?;
        total_rows += res.rows_affected();
    }

    tx.commit().await?;
    Ok(total_rows)
}

/// Safely prunes raw `system_sample` rows older than `older_than_days` (min 7, default 30)
/// strictly after verifying `event_rollups` covers the pruned window.
pub async fn prune_old_system_samples(
    pool: &SqlitePool,
    older_than_days: i64,
    dry_run: bool,
) -> Result<PruneReport, Box<dyn std::error::Error + Send + Sync>> {
    prune_old_system_samples_at(pool, older_than_days, dry_run, devices::now_utc_ms()).await
}

pub async fn prune_old_system_samples_at(
    pool: &SqlitePool,
    older_than_days: i64,
    dry_run: bool,
    now_ms: i64,
) -> Result<PruneReport, Box<dyn std::error::Error + Send + Sync>> {
    let days = older_than_days.clamp(7, 3650);
    let cutoff_utc_ms = now_ms.saturating_sub(days * DAY_MS);

    let (matching_events,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM events WHERE kind = 'system_sample' AND start_utc_ms < ?;",
    )
    .bind(cutoff_utc_ms)
    .fetch_one(pool)
    .await?;

    let (existing_rollups,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM event_rollups WHERE kind = 'system_sample' AND bucket_start_utc_ms < ?;",
    )
    .bind(cutoff_utc_ms)
    .fetch_one(pool)
    .await?;

    if dry_run || matching_events == 0 {
        return Ok(PruneReport {
            dry_run,
            older_than_days: days,
            cutoff_utc_ms,
            matching_events: matching_events as u64,
            deleted_events: 0,
            deleted_raw_events: 0,
            rollup_rows_preserved: existing_rollups as u64,
        });
    }

    rebuild_rollups(pool).await?;

    let (verified_rollups,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM event_rollups WHERE kind = 'system_sample' AND bucket_start_utc_ms < ?;",
    )
    .bind(cutoff_utc_ms)
    .fetch_one(pool)
    .await?;
    if verified_rollups <= 0 {
        return Err("refusing to prune: event_rollups has no system_sample coverage before cutoff".into());
    }

    let prev_pruned = load_pruned_before_ms(pool).await?.unwrap_or(0);
    let new_watermark = prev_pruned.max(cutoff_utc_ms);

    let mut tx = pool.begin().await?;
    let del_ev = sqlx::query("DELETE FROM events WHERE kind = 'system_sample' AND start_utc_ms < ?;")
        .bind(cutoff_utc_ms)
        .execute(&mut *tx)
        .await?
        .rows_affected();

    let del_raw = sqlx::query(
        "DELETE FROM raw_events
         WHERE NOT EXISTS (SELECT 1 FROM events e WHERE e.raw_event_id = raw_events.id);",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    sqlx::query(
        "INSERT INTO connector_state (connector, cursor, backfill_done, last_run_utc_ms, last_success_utc_ms, last_error, updated_at_utc_ms)
         VALUES (?, ?, 1, ?, ?, NULL, ?)
         ON CONFLICT(connector) DO UPDATE SET
            cursor = excluded.cursor,
            last_run_utc_ms = excluded.last_run_utc_ms,
            last_success_utc_ms = excluded.last_success_utc_ms,
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(RETENTION_CONNECTOR)
    .bind(new_watermark.to_string())
    .bind(now_ms)
    .bind(now_ms)
    .bind(now_ms)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE);").execute(pool).await;

    Ok(PruneReport {
        dry_run: false,
        older_than_days: days,
        cutoff_utc_ms,
        matching_events: matching_events as u64,
        deleted_events: del_ev,
        deleted_raw_events: del_raw,
        rollup_rows_preserved: verified_rollups as u64,
    })
}

/// Refreshes `event_rollups` once at startup and every 24h in the background until shutdown.
pub fn spawn_periodic_rollups(
    pool: SqlitePool,
    auto_prune_days: Option<i64>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(err) = rebuild_rollups(&pool).await {
            tracing::warn!(error = %err, "startup rollup refresh failed");
        }
        let mut interval = tokio::time::interval(Duration::from_secs(86_400));
        interval.tick().await; // consume immediate tick
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    match rebuild_rollups(&pool).await {
                        Ok(_) => {
                            if let Some(days) = auto_prune_days.filter(|d| *d > 0) {
                                match prune_old_system_samples(&pool, days, false).await {
                                    Ok(report) => tracing::info!(days, ?report, "auto-pruned old system_sample events"),
                                    Err(err) => tracing::warn!(days, error = %err, "auto-prune failed"),
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "periodic rollup refresh failed");
                        }
                    }
                }
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[tokio::test]
    async fn rebuild_rollups_aggregates_hourly_and_daily_without_deleting_events() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_rollups_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();

        sqlx::query(
            "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms)
             VALUES ('dev1', 'g15', 'laptop', 'hash1', 'pth_1234', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload) VALUES
             ('r1', 'dev1', 'ep1', 1, 'laptop', 1000, '{}'),
             ('r2', 'dev1', 'ep1', 2, 'laptop', 1000, '{}'),
             ('r3', 'dev1', 'ep1', 3, 'laptop', 1000, '{}');",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Two app_focus segments in the same hour for code.exe + one system_sample.
        sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms) VALUES
             ('e1', 'r1', 'dev1', 'ep1', 1, 'laptop', 'app_focus', 3_600_000, 3_630_000, 19800, 30.0, '{\"app\":\"code.exe\"}', 1000),
             ('e2', 'r2', 'dev1', 'ep1', 2, 'laptop', 'app_focus', 3_660_000, 3_720_000, 19800, 60.0, '{\"app\":\"code.exe\"}', 1000),
             ('e3', 'r3', 'dev1', 'ep1', 3, 'laptop', 'system_sample', 3_700_000, 3_700_000, 19800, 42.5, '{\"cpu_pct\":42.5}', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();

        let rollup_rows = rebuild_rollups(&pool).await.unwrap();
        assert_eq!(rollup_rows, 4); // (app_focus + system_sample) x (hour + day)

        let (count, dur_ms): (i64, i64) = sqlx::query_as(
            "SELECT event_count, total_duration_ms FROM event_rollups
             WHERE granularity = 'hour' AND kind = 'app_focus' AND subject = 'code.exe';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(dur_ms, 90_000);

        // Confirm raw/normalized events remain untouched.
        let (ev_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(ev_count, 3);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn prune_old_system_samples_respects_dry_run_keeps_non_samples_and_preserves_rollups() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_prune_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let now = 1_794_121_200_000i64;
        let old_ts = now - 35 * DAY_MS; // 35d ago
        let recent_ts = now - 5 * DAY_MS; // 5d ago

        sqlx::query(
            "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms)
             VALUES ('dev1', 'g15', 'laptop', 'hash1', 'pth_1234', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload) VALUES
             ('r_old_sys', 'dev1', 'ep1', 1, 'laptop', ?, '{}'),
             ('r_old_app', 'dev1', 'ep1', 2, 'laptop', ?, '{}'),
             ('r_new_sys', 'dev1', 'ep1', 3, 'laptop', ?, '{}');",
        )
        .bind(old_ts)
        .bind(old_ts)
        .bind(recent_ts)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms) VALUES
             ('e_old_sys', 'r_old_sys', 'dev1', 'ep1', 1, 'laptop', 'system_sample', ?, ?, 19800, 30.0, '{\"cpu_pct\":30.0}', ?),
             ('e_old_app', 'r_old_app', 'dev1', 'ep1', 2, 'laptop', 'app_focus', ?, ?, 19800, 60.0, '{\"app\":\"code.exe\"}', ?),
             ('e_new_sys', 'r_new_sys', 'dev1', 'ep1', 3, 'laptop', 'system_sample', ?, ?, 19800, 12.0, '{\"cpu_pct\":12.0}', ?);",
        )
        .bind(old_ts).bind(old_ts).bind(old_ts)
        .bind(old_ts).bind(old_ts + 60_000).bind(old_ts)
        .bind(recent_ts).bind(recent_ts).bind(recent_ts)
        .execute(&pool)
        .await
        .unwrap();

        let dry = prune_old_system_samples_at(&pool, 30, true, now).await.unwrap();
        assert_eq!(dry.matching_events, 1);
        assert_eq!(dry.deleted_events, 0);

        let real = prune_old_system_samples_at(&pool, 30, false, now).await.unwrap();
        assert_eq!(real.deleted_events, 1);
        assert_eq!(real.deleted_raw_events, 1);
        assert_eq!(real.rollup_rows_preserved, 2); // hour + day bucket for old system_sample

        // Non-sample event older than 30d and recent sample remain untouched.
        let (remaining_old_app,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM events WHERE id = 'e_old_app';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(remaining_old_app, 1);

        // Subsequent rebuild_rollups MUST preserve historical pruned system_sample buckets.
        rebuild_rollups(&pool).await.unwrap();
        let (old_sys_rollups,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM event_rollups WHERE kind = 'system_sample' AND bucket_start_utc_ms < ?;",
        )
        .bind(now - 30 * DAY_MS)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(old_sys_rollups, 2);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
