//! Redact or delete all stored references to a sensitive executable across `events` and `raw_events`.

use std::path::Path;

use serde_json::{Map, Value, json};
use sqlx::SqlitePool;

use crate::{coverage, rollups};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeMode {
    /// Replace `<exe>` with `"(private)"` in `app` and `top_processes` so duration totals remain intact.
    Redact,
    /// Delete matching `app_focus`/`screen_session` rows (and strip `<exe>` from `top_processes`).
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeReport {
    pub target_exe: String,
    pub mode: PurgeMode,
    pub dry_run: bool,
    pub events_app_rows: u64,
    pub events_sample_rows: u64,
    pub raw_events_app_rows: u64,
    pub raw_events_sample_rows: u64,
    pub rollup_rows: u64,
}

impl PurgeReport {
    pub fn total_matches(&self) -> u64 {
        self.events_app_rows
            + self.events_sample_rows
            + self.raw_events_app_rows
            + self.raw_events_sample_rows
    }
}

pub fn normalize_target_exe(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("executable name must not be empty".to_owned());
    }
    let exe = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .trim();
    if exe.is_empty() || exe.eq_ignore_ascii_case("(private)") {
        return Err(format!("invalid executable target '{raw}'"));
    }
    Ok(exe.to_owned())
}

/// Scans (and when `!dry_run`, redacts or deletes) all rows mentioning `exe` across `events` and `raw_events`.
pub async fn purge_app(
    pool: &SqlitePool,
    exe: &str,
    mode: PurgeMode,
    dry_run: bool,
) -> Result<PurgeReport, Box<dyn std::error::Error + Send + Sync>> {
    let target = normalize_target_exe(exe)?;

    let event_rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, kind, metadata
         FROM events
         WHERE kind IN ('app_focus', 'screen_session', 'system_sample')
           AND (
               LOWER(json_extract(metadata, '$.app')) = LOWER(?)
               OR json_type(metadata, '$.top_processes') = 'array'
           );",
    )
    .bind(&target)
    .fetch_all(pool)
    .await?;

    let mut events_app_updates: Vec<(String, String)> = Vec::new();
    let mut events_app_deletes: Vec<String> = Vec::new();
    let mut events_sample_updates: Vec<(String, String)> = Vec::new();

    for (id, kind, meta_str) in event_rows {
        let Ok(mut meta) = serde_json::from_str::<Map<String, Value>>(&meta_str) else {
            continue;
        };
        if matches!(kind.as_str(), "app_focus" | "screen_session") {
            let matches_app = meta
                .get("app")
                .and_then(Value::as_str)
                .is_some_and(|a| a.eq_ignore_ascii_case(&target));
            if matches_app {
                match mode {
                    PurgeMode::Redact => {
                        meta.insert("app".to_owned(), json!("(private)"));
                        events_app_updates.push((id, serde_json::to_string(&meta)?));
                    }
                    PurgeMode::Delete => {
                        events_app_deletes.push(id);
                    }
                }
            }
        } else if kind == "system_sample" && transform_top_processes(&mut meta, &target, mode) {
            events_sample_updates.push((id, serde_json::to_string(&meta)?));
        }
    }

    let raw_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, payload
         FROM raw_events
         WHERE LOWER(json_extract(payload, '$.metadata.app')) = LOWER(?)
            OR json_type(payload, '$.metadata.top_processes') = 'array';",
    )
    .bind(&target)
    .fetch_all(pool)
    .await?;

    let mut raw_app_updates: Vec<(String, String)> = Vec::new();
    let mut raw_app_deletes: Vec<String> = Vec::new();
    let mut raw_sample_updates: Vec<(String, String)> = Vec::new();

    for (id, payload_str) in raw_rows {
        let Ok(mut payload) = serde_json::from_str::<Map<String, Value>>(&payload_str) else {
            continue;
        };
        let Some(Value::Object(meta)) = payload.get_mut("metadata") else {
            continue;
        };

        let matches_app = meta
            .get("app")
            .and_then(Value::as_str)
            .is_some_and(|a| a.eq_ignore_ascii_case(&target));
        if matches_app {
            match mode {
                PurgeMode::Redact => {
                    meta.insert("app".to_owned(), json!("(private)"));
                    raw_app_updates.push((id, serde_json::to_string(&payload)?));
                }
                PurgeMode::Delete => {
                    raw_app_deletes.push(id);
                }
            }
        } else if transform_top_processes(meta, &target, mode) {
            raw_sample_updates.push((id, serde_json::to_string(&payload)?));
        }
    }

    let (rollup_rows_i64,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM event_rollups WHERE LOWER(subject) = LOWER(?);")
            .bind(&target)
            .fetch_one(pool)
            .await?;

    let report = PurgeReport {
        target_exe: target,
        mode,
        dry_run,
        events_app_rows: (events_app_updates.len() + events_app_deletes.len()) as u64,
        events_sample_rows: events_sample_updates.len() as u64,
        raw_events_app_rows: (raw_app_updates.len() + raw_app_deletes.len()) as u64,
        raw_events_sample_rows: raw_sample_updates.len() as u64,
        rollup_rows: rollup_rows_i64.max(0) as u64,
    };

    if dry_run || (report.total_matches() == 0 && report.rollup_rows == 0) {
        return Ok(report);
    }

    let mut tx = pool.begin().await?;

    for (id, meta_json) in &events_app_updates {
        sqlx::query("UPDATE events SET metadata = ? WHERE id = ?;")
            .bind(meta_json)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    for (id, meta_json) in &events_sample_updates {
        sqlx::query("UPDATE events SET metadata = ? WHERE id = ?;")
            .bind(meta_json)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    // Delete normalized events BEFORE raw_events so FK `events.raw_event_id -> raw_events.id` stays valid.
    for id in &events_app_deletes {
        sqlx::query("DELETE FROM events WHERE id = ?;")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }

    for (id, payload_json) in &raw_app_updates {
        sqlx::query("UPDATE raw_events SET payload = ? WHERE id = ?;")
            .bind(payload_json)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    for (id, payload_json) in &raw_sample_updates {
        sqlx::query("UPDATE raw_events SET payload = ? WHERE id = ?;")
            .bind(payload_json)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    for id in &raw_app_deletes {
        sqlx::query("DELETE FROM raw_events WHERE id = ?;")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;

    if mode == PurgeMode::Delete && !events_app_deletes.is_empty() {
        coverage::rebuild_all(pool).await?;
    }
    if report.rollup_rows > 0 {
        rollups::rebuild_rollups(pool).await?;
    }

    // Reclaim freed B-tree pages and truncate WAL so purged strings do not linger on disk.
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE);")
        .execute(pool)
        .await?;
    sqlx::query("VACUUM;").execute(pool).await?;

    Ok(report)
}

fn transform_top_processes(meta: &mut Map<String, Value>, target: &str, mode: PurgeMode) -> bool {
    let Some(Value::Array(arr)) = meta.get_mut("top_processes") else {
        return false;
    };

    let mut changed = false;
    match mode {
        PurgeMode::Redact => {
            for item in arr.iter_mut() {
                if let Some(obj) = item.as_object_mut()
                    && obj
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|n| n.eq_ignore_ascii_case(target))
                {
                    obj.insert("name".to_owned(), json!("(private)"));
                    changed = true;
                }
            }
        }
        PurgeMode::Delete => {
            let before = arr.len();
            arr.retain(|item| {
                !item
                    .as_object()
                    .and_then(|obj| obj.get("name"))
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(target))
            });
            changed = arr.len() != before;
            if changed && arr.is_empty() {
                meta.remove("top_processes");
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, devices};
    use telemetry_core::DeviceKind;

    async fn seed_sample_data(pool: &SqlitePool) -> String {
        let dev = devices::create_device(pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();
        let t0 = 1_796_083_200_000i64;
        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(t0)
            .bind(&dev.id)
            .execute(pool)
            .await
            .unwrap();

        let p1 = json!({
            "seq": 1,
            "source": "laptop",
            "kind": "app_focus",
            "start_utc_ms": t0,
            "end_utc_ms": t0 + 60_000,
            "tz_offset_secs": 0,
            "value": 60.0,
            "metadata": {"app": "SecretApp.exe", "session_id": "s1", "closed_reason": "app_switch"}
        });
        let p2 = json!({
            "seq": 2,
            "source": "laptop",
            "kind": "system_sample",
            "start_utc_ms": t0 + 60_000,
            "end_utc_ms": t0 + 60_000,
            "tz_offset_secs": 0,
            "value": 95.0,
            "metadata": {
                "cpu_pct": 95.0,
                "slowdown": true,
                "top_processes": [
                    {"name": "secretapp.exe", "cpu_pct": 50.0, "ram_mb": 200.0},
                    {"name": "code.exe", "cpu_pct": 10.0, "ram_mb": 300.0}
                ]
            }
        });
        let p3 = json!({
            "seq": 3,
            "source": "laptop",
            "kind": "app_focus",
            "start_utc_ms": t0 + 60_000,
            "end_utc_ms": t0 + 120_000,
            "tz_offset_secs": 0,
            "value": 60.0,
            "metadata": {"app": "code.exe", "session_id": "s2", "closed_reason": "flush"}
        });

        for (raw_id, ev_id, seq, p) in [
            ("r1", "e1", 1, p1),
            ("r2", "e2", 2, p2),
            ("r3", "e3", 3, p3),
        ] {
            sqlx::query(
                "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload)
                 VALUES (?, ?, 'ep1', ?, 'laptop', ?, ?);",
            )
            .bind(raw_id)
            .bind(&dev.id)
            .bind(seq)
            .bind(t0 + 120_000)
            .bind(serde_json::to_string(&p).unwrap())
            .execute(pool)
            .await
            .unwrap();

            sqlx::query(
                "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms)
                 VALUES (?, ?, ?, 'ep1', ?, 'laptop', ?, ?, ?, 0, ?, ?, ?);",
            )
            .bind(ev_id)
            .bind(raw_id)
            .bind(&dev.id)
            .bind(seq)
            .bind(p["kind"].as_str().unwrap())
            .bind(p["start_utc_ms"].as_i64().unwrap())
            .bind(p["end_utc_ms"].as_i64().unwrap())
            .bind(p["value"].as_f64())
            .bind(serde_json::to_string(&p["metadata"]).unwrap())
            .bind(t0 + 120_000)
            .execute(pool)
            .await
            .unwrap();
        }

        rollups::rebuild_rollups(pool).await.unwrap();
        coverage::rebuild_all(pool).await.unwrap();
        dev.id
    }

    #[tokio::test]
    async fn purge_app_dry_run_redact_and_delete_update_events_raw_events_and_caches() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_purge_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        seed_sample_data(&pool).await;

        // 1. Dry-run reports exact counts without modifying anything.
        let dry = purge_app(&pool, "SecretApp.exe", PurgeMode::Redact, true)
            .await
            .unwrap();
        assert_eq!(dry.events_app_rows, 1);
        assert_eq!(dry.events_sample_rows, 1);
        assert_eq!(dry.raw_events_app_rows, 1);
        assert_eq!(dry.raw_events_sample_rows, 1);
        assert_eq!(dry.rollup_rows, 2); // hour + day

        let (orig_app,): (String,) =
            sqlx::query_as("SELECT json_extract(metadata, '$.app') FROM events WHERE id = 'e1';")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(orig_app, "SecretApp.exe");

        // 2. Redact replaces app and top_processes entries with "(private)" in both tables + rebuilds rollups.
        let red = purge_app(&pool, "SecretApp.exe", PurgeMode::Redact, false)
            .await
            .unwrap();
        assert_eq!(red.events_app_rows, 1);
        assert_eq!(red.raw_events_sample_rows, 1);

        let (red_ev_app,): (String,) =
            sqlx::query_as("SELECT json_extract(metadata, '$.app') FROM events WHERE id = 'e1';")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(red_ev_app, "(private)");

        let (red_raw_app,): (String,) = sqlx::query_as(
            "SELECT json_extract(payload, '$.metadata.app') FROM raw_events WHERE id = 'r1';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(red_raw_app, "(private)");

        let (red_proc_name,): (String,) = sqlx::query_as(
            "SELECT json_extract(metadata, '$.top_processes[0].name') FROM events WHERE id = 'e2';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(red_proc_name, "(private)");

        let (leftover_rollups,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM event_rollups WHERE LOWER(subject) = 'secretapp.exe';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(leftover_rollups, 0);

        // 3. Delete mode removes matching app rows cleanly and strips exe from top_processes.
        let del = purge_app(&pool, "code.exe", PurgeMode::Delete, false)
            .await
            .unwrap();
        assert_eq!(del.events_app_rows, 1);
        assert_eq!(del.events_sample_rows, 1);
        assert_eq!(del.raw_events_app_rows, 1);
        assert_eq!(del.raw_events_sample_rows, 1);

        let (e3_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM events WHERE id = 'e3';")
                .fetch_one(&pool)
                .await
                .unwrap();
        let (r3_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM raw_events WHERE id = 'r3';")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(e3_count, 0);
        assert_eq!(r3_count, 0);

        // In e2, code.exe was stripped, leaving only the redacted "(private)" process.
        let (proc_len,): (i64,) = sqlx::query_as(
            "SELECT json_array_length(metadata, '$.top_processes') FROM events WHERE id = 'e2';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(proc_len, 1);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
