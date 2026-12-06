use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqlitePool};
use telemetry_core::DeviceKind;
use time::OffsetDateTime;
use ulid::Ulid;

/// Summary row returned when listing registered devices.
#[derive(Debug, Clone, FromRow)]
pub struct DeviceSummary {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub token_prefix: String,
    pub last_epoch: Option<String>,
    pub last_seq: i64,
    pub last_seen_utc_ms: Option<i64>,
    pub revoked_at_utc_ms: Option<i64>,
}

/// Result returned when creating a device; contains the one-time plaintext token.
pub struct CreatedDevice {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub token_prefix: String,
    /// Shown once to the terminal by the CLI; never persisted or logged.
    pub plaintext_token: String,
}

/// Result returned when rotating a device's bearer token; contains the new one-time plaintext token.
pub struct RotatedDevice {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub token_prefix: String,
    pub was_revoked: bool,
    /// Shown once to the terminal by the CLI; never persisted or logged.
    pub plaintext_token: String,
}

/// Authenticated device identity extracted from a valid Bearer token.
#[derive(Debug, Clone)]
pub struct AuthenticatedDevice {
    pub id: String,
    pub name: String,
}

/// Returns current UTC time in Unix milliseconds.
pub fn now_utc_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

/// Computes the lowercase hex SHA-256 digest of a plaintext bearer token.
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    bytes_to_hex(&digest)
}

fn generate_token() -> Result<String, std::io::Error> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(format!("pth_{}", bytes_to_hex(&bytes)))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn issue_token_parts() -> Result<(String, String, String), std::io::Error> {
    let plaintext_token = generate_token()?;
    let token_prefix: String = plaintext_token.chars().take(12).collect();
    let token_hash = hash_token(&plaintext_token);
    Ok((plaintext_token, token_prefix, token_hash))
}

/// Registers a new device and stores only the SHA-256 hash of its random 256-bit token.
pub async fn create_device(
    pool: &SqlitePool,
    name: &str,
    kind: DeviceKind,
) -> Result<CreatedDevice, Box<dyn std::error::Error + Send + Sync>> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("device name must not be empty".into());
    }

    let id = Ulid::new().to_string();
    let (plaintext_token, token_prefix, token_hash) = issue_token_parts()?;
    let now = now_utc_ms();

    sqlx::query(
        "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms)
         VALUES (?, ?, ?, ?, ?, ?);",
    )
    .bind(&id)
    .bind(trimmed)
    .bind(kind.as_str())
    .bind(&token_hash)
    .bind(&token_prefix)
    .bind(now)
    .execute(pool)
    .await?;

    Ok(CreatedDevice {
        id,
        name: trimmed.to_owned(),
        kind,
        token_prefix,
        plaintext_token,
    })
}

/// Lists all devices ordered by creation time.
pub async fn list_devices(pool: &SqlitePool) -> Result<Vec<DeviceSummary>, sqlx::Error> {
    sqlx::query_as::<_, DeviceSummary>(
        "SELECT id, name, kind, token_prefix, last_epoch, last_seq,
                last_seen_utc_ms, revoked_at_utc_ms
         FROM devices
         ORDER BY created_at_utc_ms ASC;",
    )
    .fetch_all(pool)
    .await
}

/// Revokes an active device by `id` or `name` without deleting its historical events.
/// Returns `Ok(true)` if an active device was revoked, `Ok(false)` if not found or already revoked.
pub async fn revoke_device(pool: &SqlitePool, target: &str) -> Result<bool, sqlx::Error> {
    let now = now_utc_ms();
    let result = sqlx::query(
        "UPDATE devices
         SET revoked_at_utc_ms = ?
         WHERE (id = ? OR name = ?) AND revoked_at_utc_ms IS NULL;",
    )
    .bind(now)
    .bind(target)
    .bind(target)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() > 0)
}

/// Rotates the bearer token for an existing device (active or revoked) while preserving its ID
/// and historical events. Re-activates the device if it was previously revoked.
pub async fn rotate_device_token(
    pool: &SqlitePool,
    target: &str,
) -> Result<Option<RotatedDevice>, Box<dyn std::error::Error + Send + Sync>> {
    let existing: Option<(String, String, String, Option<i64>)> = sqlx::query_as(
        "SELECT id, name, kind, revoked_at_utc_ms
         FROM devices
         WHERE id = ? OR name = ?;",
    )
    .bind(target)
    .bind(target)
    .fetch_optional(pool)
    .await?;

    let Some((id, name, kind, revoked_at)) = existing else {
        return Ok(None);
    };

    let (plaintext_token, token_prefix, token_hash) = issue_token_parts()?;
    sqlx::query(
        "UPDATE devices
         SET token_hash = ?, token_prefix = ?, revoked_at_utc_ms = NULL
         WHERE id = ?;",
    )
    .bind(&token_hash)
    .bind(&token_prefix)
    .bind(&id)
    .execute(pool)
    .await?;

    Ok(Some(RotatedDevice {
        id,
        name,
        kind,
        token_prefix,
        was_revoked: revoked_at.is_some(),
        plaintext_token,
    }))
}

/// Looks up an active (non-revoked) device matching the presented bearer token.
pub async fn authenticate_token(
    pool: &SqlitePool,
    token: &str,
) -> Result<Option<AuthenticatedDevice>, sqlx::Error> {
    let token_hash = hash_token(token);
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT id, name
         FROM devices
         WHERE token_hash = ? AND revoked_at_utc_ms IS NULL;",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|(id, name)| AuthenticatedDevice { id, name }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[tokio::test]
    async fn rotate_device_token_reactivates_revoked_device_and_invalidates_old_token() {
        let db_path = std::env::temp_dir().join(format!(
            "telemetry_rotate_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&db_path).await.unwrap();

        let created = create_device(&pool, "g15-windows", DeviceKind::Laptop)
            .await
            .unwrap();
        assert!(authenticate_token(&pool, &created.plaintext_token)
            .await
            .unwrap()
            .is_some());

        assert!(revoke_device(&pool, "g15-windows").await.unwrap());
        assert!(authenticate_token(&pool, &created.plaintext_token)
            .await
            .unwrap()
            .is_none());

        let rotated = rotate_device_token(&pool, "g15-windows")
            .await
            .unwrap()
            .expect("existing revoked device should rotate");
        assert_eq!(rotated.id, created.id);
        assert!(rotated.was_revoked);
        assert_ne!(rotated.plaintext_token, created.plaintext_token);

        assert!(authenticate_token(&pool, &created.plaintext_token)
            .await
            .unwrap()
            .is_none());
        let authed = authenticate_token(&pool, &rotated.plaintext_token)
            .await
            .unwrap()
            .expect("rotated token should authenticate immediately");
        assert_eq!(authed.id, created.id);
        assert_eq!(authed.name, "g15-windows");

        assert!(rotate_device_token(&pool, "nonexistent")
            .await
            .unwrap()
            .is_none());

        pool.close().await;
        let _ = std::fs::remove_file(&db_path);
    }
}
