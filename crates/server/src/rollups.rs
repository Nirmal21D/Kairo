use sqlx::SqlitePool;

use crate::devices;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;

/// Rebuilds hourly and daily rollups into `event_rollups` from `events`.
/// Intentionally does NOT delete any raw or normalized events (retention deletion stays off
/// until explicitly enabled in a future phase).
pub async fn rebuild_rollups(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let now_ms = devices::now_utc_ms();
    let mut tx = pool.begin().await?;

    sqlx::query("DELETE FROM event_rollups;")
        .execute(&mut *tx)
        .await?;

    let mut total_rows = 0u64;
    for (granularity, bucket_ms) in [("hour", HOUR_MS), ("day", DAY_MS)] {
        let res = sqlx::query(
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
                    WHEN 'notification_summary' THEN COALESCE(
                        NULLIF(json_extract(metadata, '$.package'), ''),
                        json_extract(metadata, '$.app'),
                        ''
                    )
                    WHEN 'battery_sample' THEN COALESCE(json_extract(metadata, '$.charge_source'), '')
                    ELSE ''
                END AS subject,
                COUNT(*) AS event_count,
                SUM(MAX(0, end_utc_ms - start_utc_ms)) AS total_duration_ms,
                AVG(value) AS avg_value,
                MIN(value) AS min_value,
                MAX(value) AS max_value,
                ? AS updated_at_utc_ms
             FROM events
             GROUP BY bucket_start_utc_ms, granularity, COALESCE(device_id, ''), source, kind, subject;",
        )
        .bind(bucket_ms)
        .bind(bucket_ms)
        .bind(granularity)
        .bind(now_ms)
        .execute(&mut *tx)
        .await?;

        total_rows += res.rows_affected();
    }

    tx.commit().await?;
    Ok(total_rows)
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
}
