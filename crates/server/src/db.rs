use std::{path::Path, str::FromStr, time::Duration};

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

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
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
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
                "events",
                "raw_events"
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
}
