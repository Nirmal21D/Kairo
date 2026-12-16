use std::{path::Path, str::FromStr, time::Duration};

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

/// Summary returned by `verify_database` on a SQLite file or restored snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbVerification {
    pub integrity_check: String,
    pub devices_count: i64,
    pub raw_events_count: i64,
    pub events_count: i64,
    pub connector_state_count: i64,
    pub coverage_count: i64,
}

/// Opens a SQLite connection pool in WAL mode with foreign keys enforced
/// and applies all embedded sqlx migrations.
pub async fn open_pool(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(sqlx::Error::Io)?;
    }

    let db_url = format!("sqlite://{}", db_path.display());
    let options = SqliteConnectOptions::from_str(&db_url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .pragma("temp_store", "memory")
        .pragma("cache_size", "-8000")
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

/// Opens an existing SQLite database in WAL mode without creating or running migrations.
/// Used by `backup` so taking a snapshot never alters the source DB's schema.
pub async fn open_existing_pool_no_migrate(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    if !db_path.exists() {
        return Err(sqlx::Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("database file not found: {}", db_path.display()),
        )));
    }

    let db_url = format!("sqlite://{}", db_path.display());
    let options = SqliteConnectOptions::from_str(&db_url)?
        .create_if_missing(false)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
}

/// Opens an existing SQLite file in strict read-only mode without creating or migrating it.
pub async fn open_readonly_pool(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    if !db_path.exists() {
        return Err(sqlx::Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("database file not found: {}", db_path.display()),
        )));
    }

    let db_url = format!("sqlite://{}", db_path.display());
    let options = SqliteConnectOptions::from_str(&db_url)?
        .create_if_missing(false)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));

    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
}

/// Writes a consistent, standalone SQLite snapshot using `VACUUM INTO`, safe even while
/// the server is running in WAL mode with uncheckpointed writes.
pub async fn backup_database(
    pool: &SqlitePool,
    out_path: &Path,
    overwrite: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if out_path.exists() && !overwrite {
        return Err(format!(
            "backup destination '{}' already exists; pass --overwrite or choose a new filename",
            out_path.display()
        )
        .into());
    }

    let parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    let file_name = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("backup destination must have a valid filename")?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_path = parent.join(format!(".{file_name}.tmp.{unique}"));
    let tmp_str = tmp_path
        .to_str()
        .ok_or("backup temporary path must be valid UTF-8")?;

    let vacuum_res = sqlx::query("VACUUM INTO ?;")
        .bind(tmp_str)
        .execute(pool)
        .await;

    if let Err(err) = vacuum_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    if let Err(err) = std::fs::rename(&tmp_path, out_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    Ok(())
}

/// Runs `PRAGMA integrity_check` and collects row counts from a SQLite file in read-only mode.
pub async fn verify_database(db_path: &Path) -> Result<DbVerification, sqlx::Error> {
    let pool = open_readonly_pool(db_path).await?;
    let res = async {
        let (integrity_check,): (String,) = sqlx::query_as("PRAGMA integrity_check;")
            .fetch_one(&pool)
            .await?;
        let (devices_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM devices;")
            .fetch_one(&pool)
            .await?;
        let (raw_events_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM raw_events;")
            .fetch_one(&pool)
            .await?;
        let (events_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await?;
        let (connector_state_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM connector_state;")
                .fetch_one(&pool)
                .await?;
        let (coverage_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM coverage;")
            .fetch_one(&pool)
            .await?;

        Ok(DbVerification {
            integrity_check,
            devices_count,
            raw_events_count,
            events_count,
            connector_state_count,
            coverage_count,
        })
    }
    .await;

    pool.close().await;
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn temp_db_pool(name: &str) -> (SqlitePool, std::path::PathBuf) {
        let mut path = std::env::temp_dir();
        let unique = format!(
            "telemetry_test_{}_{}.db",
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        path.push(unique);
        let pool = open_pool(&path).await.expect("failed to open test db");
        (pool, path)
    }

    #[tokio::test]
    async fn migration_creates_tables_in_wal_mode() {
        let (pool, path) = temp_db_pool("wal_and_tables").await;

        let mode: (String,) = sqlx::query_as("PRAGMA journal_mode;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(mode.0.to_lowercase(), "wal");

        let fk: (i64,) = sqlx::query_as("PRAGMA foreign_keys;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(fk.0, 1);

        let tables: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name != '_sqlx_migrations' ORDER BY name;",
        )
        .fetch_all(&pool)
        .await
        .unwrap();

        let names: Vec<String> = tables.into_iter().map(|t| t.0).collect();
        assert_eq!(
            names,
            vec![
                "connector_state",
                "coverage",
                "devices",
                "doomscroll_config",
                "event_rollups",
                "events",
                "pairing_codes",
                "raw_events",
                "sleep_overrides"
            ]
        );

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn migration_enforces_lifecycle_vocab_and_epoch_dedup() {
        let (pool, path) = temp_db_pool("constraints").await;

        sqlx::query(
            "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms) VALUES ('dev1', 'g15', 'laptop', 'hash1', 'tok_1234', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload) VALUES ('raw1', 'dev1', 'ep1', 1, 'laptop', 1000, '{\"state\":\"agent_start\"}');",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Duplicate (device_id, epoch, seq) must conflict.
        let dup = sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload) VALUES ('raw2', 'dev1', 'ep1', 1, 'laptop', 1001, '{\"state\":\"agent_start\"}');",
        )
        .execute(&pool)
        .await;
        assert!(dup.is_err());

        // Same seq under a new epoch (reinstalled agent) must succeed.
        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload) VALUES ('raw3', 'dev1', 'ep2', 1, 'laptop', 1002, '{\"state\":\"agent_start\"}');",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Invalid lifecycle state must be rejected by CHECK constraint.
        let bad_lifecycle = sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms) VALUES ('ev1', 'raw1', 'dev1', 'ep1', 1, 'laptop', 'device_lifecycle', 1000, 1000, 19800, '{\"state\":\"crashed\"}', 1000);",
        )
        .execute(&pool)
        .await;
        assert!(bad_lifecycle.is_err());

        // Valid lifecycle state ('agent_start') succeeds.
        sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms) VALUES ('ev1', 'raw1', 'dev1', 'ep1', 1, 'laptop', 'device_lifecycle', 1000, 1000, 19800, '{\"state\":\"agent_start\"}', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn backup_and_verify_snapshot_while_wal_is_open() {
        let (pool, path) = temp_db_pool("wal_backup").await;

        sqlx::query(
            "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms) VALUES ('dev1', 'g15', 'laptop', 'hash1', 'pth_1234', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload) VALUES ('raw1', 'dev1', 'ep1', 1, 'laptop', 1000, '{\"seq\":1}');",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms) VALUES ('ev1', 'raw1', 'dev1', 'ep1', 1, 'laptop', 'app_focus', 1000, 2000, 19800, '{}', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();

        let snap_path = path.with_extension("snapshot.db");
        backup_database(&pool, &snap_path, false).await.unwrap();
        assert!(snap_path.exists());

        // Refusing overwrite by default protects existing snapshots.
        assert!(backup_database(&pool, &snap_path, false).await.is_err());

        // Write another row to the live DB after taking the snapshot to confirm isolation.
        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload) VALUES ('raw2', 'dev1', 'ep1', 2, 'laptop', 2000, '{\"seq\":2}');",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms) VALUES ('ev2', 'raw2', 'dev1', 'ep1', 2, 'laptop', 'app_focus', 2000, 3000, 19800, '{}', 2000);",
        )
        .execute(&pool)
        .await
        .unwrap();

        let v1 = verify_database(&snap_path).await.unwrap();
        assert_eq!(v1.integrity_check, "ok");
        assert_eq!(v1.devices_count, 1);
        assert_eq!(v1.raw_events_count, 1);
        assert_eq!(v1.events_count, 1);

        // Overwriting snapshot picks up the second event cleanly.
        backup_database(&pool, &snap_path, true).await.unwrap();
        let v2 = verify_database(&snap_path).await.unwrap();
        assert_eq!(v2.integrity_check, "ok");
        assert_eq!(v2.events_count, 2);

        pool.close().await;
        let _ = std::fs::remove_file(&snap_path);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn migration_0002_is_non_destructive_and_migrates_legacy_clock_skew_flags() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_mig0002_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let db_url = format!("sqlite://{}", path.display());
        let opts = SqliteConnectOptions::from_str(&db_url)
            .unwrap()
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        let raw_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();

        // Apply ONLY 0001_initial.sql manually, then insert legacy rows (one with _flags, one normal).
        let sql_0001 = include_str!("../migrations/0001_initial.sql");
        sqlx::raw_sql(sql_0001).execute(&raw_pool).await.unwrap();

        sqlx::query(
            "INSERT INTO raw_events (id, source, external_id, received_at_utc_ms, payload) VALUES
             ('r1', 'listenbrainz', '100:m1', 1000, '{\"listened_at\":100}'),
             ('r2', 'listenbrainz', '200:m2', 1000, '{\"listened_at\":200}');",
        )
        .execute(&raw_pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO events (id, raw_event_id, source, kind, external_id, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms) VALUES
             ('e1', 'r1', 'listenbrainz', 'listen', '100:m1', 100000, 100000, 19800, '{\"track_name\":\"A\",\"_flags\":[\"future_timestamp\"]}', 1000),
             ('e2', 'r2', 'listenbrainz', 'listen', '200:m2', 200000, 200000, 19800, '{\"track_name\":\"B\"}', 1000);",
        )
        .execute(&raw_pool)
        .await
        .unwrap();

        // Now apply 0002_clock_skew_and_rollups.sql on top of the populated 0001 DB.
        let sql_0002 = include_str!("../migrations/0002_clock_skew_and_rollups.sql");
        sqlx::raw_sql(sql_0002).execute(&raw_pool).await.unwrap();

        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&raw_pool)
            .await
            .unwrap();
        assert_eq!(count, 2);

        let (e1_flag, e1_meta): (i64, String) =
            sqlx::query_as("SELECT clock_skew_flagged, metadata FROM events WHERE id = 'e1';")
                .fetch_one(&raw_pool)
                .await
                .unwrap();
        assert_eq!(e1_flag, 1);
        assert!(!e1_meta.contains("_flags"));
        assert!(e1_meta.contains("\"track_name\":\"A\""));

        let (e2_flag,): (i64,) =
            sqlx::query_as("SELECT clock_skew_flagged FROM events WHERE id = 'e2';")
                .fetch_one(&raw_pool)
                .await
                .unwrap();
        assert_eq!(e2_flag, 0);

        raw_pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
