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

/// Default pairing code lifetime (10 minutes).
pub const PAIRING_CODE_TTL_MS: i64 = 10 * 60 * 1_000;

/// Single-use pairing code generated for QR or manual entry.
#[derive(Debug, Clone)]
pub struct CreatedPairingCode {
    pub id: String,
    pub code: String,
    pub device_name: String,
    pub device_kind: DeviceKind,
    #[allow(dead_code)]
    pub expires_at_utc_ms: i64,
}

/// Device credentials returned once when claiming a valid pairing code.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ClaimedDevice {
    pub device_id: String,
    pub device_name: String,
    pub device_kind: String,
    pub bearer_token: String,
    pub token_prefix: String,
}

/// Errors produced when claiming a pairing code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairClaimError {
    InvalidOrExpired,
    AlreadyUsed,
    InvalidDeviceName,
    Internal(String),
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

/// Normalizes user-entered or QR-scanned pairing codes into `KAIRO-XXXX-XXXX`.
pub fn normalize_pairing_code(raw: &str) -> Option<String> {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let body = compact.strip_prefix("KAIRO").unwrap_or(&compact);
    if body.len() != 8 || !body.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(format!("KAIRO-{}-{}", &body[0..4], &body[4..8]))
}

fn generate_pairing_code() -> Result<String, std::io::Error> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 8];
    getrandom::getrandom(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    let chars: String = bytes
        .iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect();
    Ok(format!("KAIRO-{}-{}", &chars[0..4], &chars[4..8]))
}

/// Creates a short-lived single-use pairing code stored only as a SHA-256 hash.
pub async fn create_pairing_code(
    pool: &SqlitePool,
    device_name: &str,
    kind: DeviceKind,
    ttl_ms: i64,
) -> Result<CreatedPairingCode, Box<dyn std::error::Error + Send + Sync>> {
    let trimmed = device_name.trim();
    if trimmed.is_empty() {
        return Err("device name must not be empty".into());
    }
    if !matches!(kind, DeviceKind::Laptop | DeviceKind::Phone) {
        return Err("pairing only supports laptop or phone devices".into());
    }

    let id = Ulid::new().to_string();
    let code = generate_pairing_code()?;
    let code_hash = hash_token(&code);
    let now = now_utc_ms();
    let expires_at_utc_ms = now + ttl_ms.max(60_000);

    // Opportunistically clean up expired unused codes older than 24h.
    let _ = sqlx::query(
        "DELETE FROM pairing_codes WHERE expires_at_utc_ms < ? AND used_at_utc_ms IS NULL;",
    )
    .bind(now - 86_400_000)
    .execute(pool)
    .await;

    sqlx::query(
        "INSERT INTO pairing_codes
            (id, code_hash, device_name, device_kind, expires_at_utc_ms, created_at_utc_ms)
         VALUES (?, ?, ?, ?, ?, ?);",
    )
    .bind(&id)
    .bind(&code_hash)
    .bind(trimmed)
    .bind(kind.as_str())
    .bind(expires_at_utc_ms)
    .bind(now)
    .execute(pool)
    .await?;

    Ok(CreatedPairingCode {
        id,
        code,
        device_name: trimmed.to_owned(),
        device_kind: kind,
        expires_at_utc_ms,
    })
}

/// Atomically claims a single-use pairing code and mints a device + bearer token once.
pub async fn claim_pairing_code(
    pool: &SqlitePool,
    raw_code: &str,
    override_device_name: Option<&str>,
) -> Result<ClaimedDevice, PairClaimError> {
    let Some(normalized) = normalize_pairing_code(raw_code) else {
        return Err(PairClaimError::InvalidOrExpired);
    };
    let code_hash = hash_token(&normalized);
    let now = now_utc_ms();

    let mut tx = pool
        .begin()
        .await
        .map_err(|e| PairClaimError::Internal(e.to_string()))?;

    let claimed: Option<(String, String)> = sqlx::query_as(
        "UPDATE pairing_codes
         SET used_at_utc_ms = ?
         WHERE code_hash = ? AND used_at_utc_ms IS NULL AND expires_at_utc_ms > ?
         RETURNING device_name, device_kind;",
    )
    .bind(now)
    .bind(&code_hash)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| PairClaimError::Internal(e.to_string()))?;

    let Some((default_name, device_kind)) = claimed else {
        let existing: Option<(Option<i64>,)> =
            sqlx::query_as("SELECT used_at_utc_ms FROM pairing_codes WHERE code_hash = ?;")
                .bind(&code_hash)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| PairClaimError::Internal(e.to_string()))?;
        return match existing {
            Some((Some(_),)) => Err(PairClaimError::AlreadyUsed),
            _ => Err(PairClaimError::InvalidOrExpired),
        };
    };

    let final_name = match override_device_name.map(str::trim) {
        Some("") => default_name,
        Some(custom) => {
            if custom.len() > 80 {
                return Err(PairClaimError::InvalidDeviceName);
            }
            custom.to_owned()
        }
        None => default_name,
    };

    let device_id = Ulid::new().to_string();
    let (bearer_token, token_prefix, token_hash) =
        issue_token_parts().map_err(|e| PairClaimError::Internal(e.to_string()))?;

    sqlx::query(
        "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms)
         VALUES (?, ?, ?, ?, ?, ?);",
    )
    .bind(&device_id)
    .bind(&final_name)
    .bind(&device_kind)
    .bind(&token_hash)
    .bind(&token_prefix)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| PairClaimError::Internal(e.to_string()))?;

    tx.commit()
        .await
        .map_err(|e| PairClaimError::Internal(e.to_string()))?;

    Ok(ClaimedDevice {
        device_id,
        device_name: final_name,
        device_kind,
        bearer_token,
        token_prefix,
    })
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

    #[tokio::test]
    async fn pairing_code_lifecycle_is_single_use_and_enforces_expiry() {
        let pool = db::open_pool(std::path::Path::new(":memory:"))
            .await
            .unwrap();

        let created = create_pairing_code(&pool, "pixel-9", DeviceKind::Phone, PAIRING_CODE_TTL_MS)
            .await
            .unwrap();
        assert!(created.code.starts_with("KAIRO-"));

        // Normalize lowercase without prefix.
        let short = created.code.strip_prefix("KAIRO-").unwrap().to_lowercase();
        let claimed = claim_pairing_code(&pool, &short, Some("Pixel 9 Pro"))
            .await
            .expect("first claim should succeed");
        assert_eq!(claimed.device_name, "Pixel 9 Pro");
        assert_eq!(claimed.device_kind, "phone");
        assert!(authenticate_token(&pool, &claimed.bearer_token)
            .await
            .unwrap()
            .is_some());

        // Second claim of the same code must fail as AlreadyUsed.
        let second = claim_pairing_code(&pool, &created.code, None)
            .await
            .unwrap_err();
        assert_eq!(second, PairClaimError::AlreadyUsed);

        // Expired code must fail as InvalidOrExpired.
        let expired = create_pairing_code(&pool, "old-laptop", DeviceKind::Laptop, 60_000)
            .await
            .unwrap();
        sqlx::query("UPDATE pairing_codes SET expires_at_utc_ms = 1 WHERE id = ?;")
            .bind(&expired.id)
            .execute(&pool)
            .await
            .unwrap();
        let exp_err = claim_pairing_code(&pool, &expired.code, None)
            .await
            .unwrap_err();
        assert_eq!(exp_err, PairClaimError::InvalidOrExpired);

        pool.close().await;
    }
}
