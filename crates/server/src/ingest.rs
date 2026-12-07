use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use sqlx::SqlitePool;
use telemetry_core::{
    FUTURE_SKEW_THRESHOLD_MS, IngestBatchRequest, IngestBatchResponse, MAX_BATCH_EVENTS,
};
use ulid::Ulid;

use crate::{coverage, devices};

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

pub enum IngestError {
    Unauthorized(&'static str),
    BadRequest(String),
    PayloadTooLarge(String),
    Internal(String),
}

impl IntoResponse for IngestError {
    fn into_response(self) -> Response {
        let (status, msg) = match self {
            Self::Unauthorized(m) => (StatusCode::UNAUTHORIZED, m.to_owned()),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            Self::PayloadTooLarge(m) => (StatusCode::PAYLOAD_TOO_LARGE, m),
            Self::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
        };
        (status, Json(ErrorBody { error: msg })).into_response()
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = raw.strip_prefix("Bearer ")?.trim();
    if token.is_empty() { None } else { Some(token) }
}

/// `POST /v1/ingest` — authenticates the device token, validates the batch, and
/// stores raw + normalized events atomically in a single SQLite transaction.
pub async fn handle_ingest(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
    Json(batch): Json<IngestBatchRequest>,
) -> Result<Json<IngestBatchResponse>, IngestError> {
    let token = extract_bearer_token(&headers)
        .ok_or(IngestError::Unauthorized("missing or malformed bearer token"))?;

    let device = devices::authenticate_token(&pool, token)
        .await
        .map_err(|e| IngestError::Internal(format!("auth lookup failed: {e}")))?
        .ok_or(IngestError::Unauthorized("unknown or revoked device token"))?;

    let epoch = batch.epoch.trim();
    if epoch.is_empty() {
        return Err(IngestError::BadRequest("epoch must not be empty".to_owned()));
    }
    if batch.events.len() > MAX_BATCH_EVENTS {
        return Err(IngestError::PayloadTooLarge(format!(
            "batch exceeds max of {MAX_BATCH_EVENTS} events (got {})",
            batch.events.len()
        )));
    }

    // Validate the entire batch up front so invalid payloads fail before DB writes.
    for event in &batch.events {
        event.validate().map_err(IngestError::BadRequest)?;
    }

    let received_at = devices::now_utc_ms();
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| IngestError::Internal(format!("failed to begin transaction: {e}")))?;

    let mut accepted = 0usize;
    let mut duplicates = 0usize;
    let mut flagged_future_timestamps = 0usize;
    let mut max_seq: Option<i64> = None;

    for event in &batch.events {
        max_seq = Some(max_seq.map_or(event.seq, |cur| cur.max(event.seq)));

        let raw_id = Ulid::new().to_string();
        let raw_payload = serde_json::to_string(event)
            .map_err(|e| IngestError::Internal(format!("failed to serialize raw event: {e}")))?;

        let raw_insert = sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT DO NOTHING;",
        )
        .bind(&raw_id)
        .bind(&device.id)
        .bind(epoch)
        .bind(event.seq)
        .bind(event.source.trim())
        .bind(received_at)
        .bind(&raw_payload)
        .execute(&mut *tx)
        .await
        .map_err(|e| IngestError::Internal(format!("raw_events insert failed: {e}")))?;

        if raw_insert.rows_affected() == 0 {
            duplicates += 1;
            continue;
        }

        let is_future_skewed = event.start_utc_ms > received_at + FUTURE_SKEW_THRESHOLD_MS
            || event.end_utc_ms > received_at + FUTURE_SKEW_THRESHOLD_MS;

        if is_future_skewed {
            flagged_future_timestamps += 1;
            tracing::warn!(
                device_id = %device.id,
                device_name = %device.name,
                seq = event.seq,
                start_utc_ms = event.start_utc_ms,
                end_utc_ms = event.end_utc_ms,
                received_at_utc_ms = received_at,
                "flagging event with far-future timestamp"
            );
        }

        let is_daily_steps = event.kind.trim() == "steps"
            && event
                .metadata
                .get("granularity")
                .and_then(|v| v.as_str())
                == Some("daily");

        if is_daily_steps {
            let (max_existing_end,): (Option<i64>,) = sqlx::query_as(
                "SELECT MAX(end_utc_ms)
                 FROM events
                 WHERE device_id = ?
                   AND kind = 'steps'
                   AND date((start_utc_ms / 1000) + tz_offset_secs, 'unixepoch')
                     = date((? / 1000) + ?, 'unixepoch');",
            )
            .bind(&device.id)
            .bind(event.start_utc_ms)
            .bind(event.tz_offset_secs)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| IngestError::Internal(format!("daily steps lookup failed: {e}")))?;

            if max_existing_end.is_some_and(|existing_end| existing_end > event.end_utc_ms) {
                accepted += 1;
                continue;
            }

            sqlx::query(
                "DELETE FROM events
                 WHERE device_id = ?
                   AND kind = 'steps'
                   AND date((start_utc_ms / 1000) + tz_offset_secs, 'unixepoch')
                     = date((? / 1000) + ?, 'unixepoch');",
            )
            .bind(&device.id)
            .bind(event.start_utc_ms)
            .bind(event.tz_offset_secs)
            .execute(&mut *tx)
            .await
            .map_err(|e| IngestError::Internal(format!("daily steps replace failed: {e}")))?;
        }

        let meta_json = serde_json::to_string(&event.metadata)
            .map_err(|e| IngestError::Internal(format!("failed to serialize metadata: {e}")))?;
        let event_id = Ulid::new().to_string();

        sqlx::query(
            "INSERT INTO events (
                id, raw_event_id, device_id, epoch, seq, source, kind,
                start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata,
                clock_skew_flagged, created_at_utc_ms
             )
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
        )
        .bind(&event_id)
        .bind(&raw_id)
        .bind(&device.id)
        .bind(epoch)
        .bind(event.seq)
        .bind(event.source.trim())
        .bind(event.kind.trim())
        .bind(event.start_utc_ms)
        .bind(event.end_utc_ms)
        .bind(event.tz_offset_secs)
        .bind(event.value)
        .bind(&meta_json)
        .bind(i64::from(is_future_skewed))
        .bind(received_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| IngestError::Internal(format!("events insert failed: {e}")))?;

        accepted += 1;
    }

    if let Some(batch_max_seq) = max_seq {
        sqlx::query(
            "UPDATE devices
             SET last_seq = CASE WHEN last_epoch = ? THEN MAX(last_seq, ?) ELSE ? END,
                 last_epoch = ?,
                 last_seen_utc_ms = ?
             WHERE id = ?;",
        )
        .bind(epoch)
        .bind(batch_max_seq)
        .bind(batch_max_seq)
        .bind(epoch)
        .bind(received_at)
        .bind(&device.id)
        .execute(&mut *tx)
        .await
        .map_err(|e| IngestError::Internal(format!("device update failed: {e}")))?;
    } else {
        sqlx::query("UPDATE devices SET last_seen_utc_ms = ? WHERE id = ?;")
            .bind(received_at)
            .bind(&device.id)
            .execute(&mut *tx)
            .await
            .map_err(|e| IngestError::Internal(format!("device heartbeat update failed: {e}")))?;
    }

    tx.commit()
        .await
        .map_err(|e| IngestError::Internal(format!("failed to commit transaction: {e}")))?;

    if accepted > 0
        && let Err(e) = coverage::rebuild_for_device(&pool, &device.id, received_at).await
    {
        tracing::warn!(device_id = %device.id, error = %e, "failed to refresh coverage cache");
    }

    Ok(Json(IngestBatchResponse {
        accepted,
        duplicates,
        highest_confirmed_seq: max_seq,
        flagged_future_timestamps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::{Map, json};
    use telemetry_core::{DeviceKind, IngestEvent, MAX_INGEST_BODY_BYTES};
    use tower::ServiceExt;

    use crate::{build_router, db};

    async fn setup_test_app(name: &str) -> (axum::Router, SqlitePool, std::path::PathBuf) {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_ingest_test_{}_{}.db",
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let app = build_router(pool.clone());
        (app, pool, path)
    }

    async fn cleanup(pool: SqlitePool, path: std::path::PathBuf) {
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    fn sample_event(seq: i64, start_utc_ms: i64) -> IngestEvent {
        let mut metadata = Map::new();
        metadata.insert("app".to_owned(), json!("wezterm"));
        IngestEvent {
            seq,
            source: "laptop".to_owned(),
            kind: "app_focus".to_owned(),
            start_utc_ms,
            end_utc_ms: start_utc_ms + 1000,
            tz_offset_secs: 19800,
            value: Some(1.0),
            metadata,
        }
    }

    async fn post_ingest(
        app: &axum::Router,
        token: Option<&str>,
        body: Vec<u8>,
    ) -> (StatusCode, Vec<u8>) {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/v1/ingest")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(t) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let req = builder.body(Body::from(body)).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap().to_vec();
        (status, bytes)
    }

    #[tokio::test]
    async fn duplicate_batch_and_partial_retry_are_idempotent() {
        let (app, pool, path) = setup_test_app("dup_and_partial").await;
        let dev = devices::create_device(&pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();

        let now = devices::now_utc_ms();
        let batch1 = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-1".to_owned(),
            events: vec![sample_event(1, now - 5000), sample_event(2, now - 4000)],
        })
        .unwrap();

        // First upload: both accepted.
        let (status, body) = post_ingest(&app, Some(&dev.plaintext_token), batch1.clone()).await;
        assert_eq!(status, StatusCode::OK);
        let ack: IngestBatchResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            ack,
            IngestBatchResponse {
                accepted: 2,
                duplicates: 0,
                highest_confirmed_seq: Some(2),
                flagged_future_timestamps: 0,
            }
        );

        // Exact retry of batch1: 0 accepted, 2 duplicates, still confirms seq 2.
        let (status, body) = post_ingest(&app, Some(&dev.plaintext_token), batch1).await;
        assert_eq!(status, StatusCode::OK);
        let ack: IngestBatchResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(ack.accepted, 0);
        assert_eq!(ack.duplicates, 2);
        assert_eq!(ack.highest_confirmed_seq, Some(2));

        // Partial overlap retry: seq [2, 3] -> 1 duplicate, 1 accepted, confirms seq 3.
        let batch2 = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-1".to_owned(),
            events: vec![sample_event(2, now - 4000), sample_event(3, now - 3000)],
        })
        .unwrap();
        let (status, body) = post_ingest(&app, Some(&dev.plaintext_token), batch2).await;
        assert_eq!(status, StatusCode::OK);
        let ack: IngestBatchResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(ack.accepted, 1);
        assert_eq!(ack.duplicates, 1);
        assert_eq!(ack.highest_confirmed_seq, Some(3));

        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 3);

        cleanup(pool, path).await;
    }

    #[tokio::test]
    async fn reinstalled_agent_with_new_epoch_does_not_drop_seq_1() {
        let (app, pool, path) = setup_test_app("new_epoch").await;
        let dev = devices::create_device(&pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();

        let now = devices::now_utc_ms();
        let ep1 = serde_json::to_vec(&IngestBatchRequest {
            epoch: "install-1".to_owned(),
            events: vec![sample_event(1, now - 10_000)],
        })
        .unwrap();
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), ep1).await;
        assert_eq!(status, StatusCode::OK);

        // Agent reinstalled: counter restarts at seq = 1 under a new epoch.
        let ep2 = serde_json::to_vec(&IngestBatchRequest {
            epoch: "install-2".to_owned(),
            events: vec![sample_event(1, now - 2_000)],
        })
        .unwrap();
        let (status, body) = post_ingest(&app, Some(&dev.plaintext_token), ep2).await;
        assert_eq!(status, StatusCode::OK);
        let ack: IngestBatchResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(ack.accepted, 1);
        assert_eq!(ack.duplicates, 0);
        assert_eq!(ack.highest_confirmed_seq, Some(1));

        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);

        cleanup(pool, path).await;
    }

    #[tokio::test]
    async fn unknown_and_revoked_tokens_return_401_and_preserve_history() {
        let (app, pool, path) = setup_test_app("revoked_token").await;
        let dev = devices::create_device(&pool, "phone", DeviceKind::Phone)
            .await
            .unwrap();

        let now = devices::now_utc_ms();
        let payload = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-a".to_owned(),
            events: vec![sample_event(1, now - 3000)],
        })
        .unwrap();

        // Unknown token -> 401.
        let (status, _) = post_ingest(&app, Some("pth_invalid_token"), payload.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Valid token -> 200.
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), payload.clone()).await;
        assert_eq!(status, StatusCode::OK);

        // Revoke device -> subsequent uploads return 401.
        assert!(devices::revoke_device(&pool, "phone").await.unwrap());
        let payload_next = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-a".to_owned(),
            events: vec![sample_event(2, now - 1000)],
        })
        .unwrap();
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), payload_next).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Historical event stored before revocation remains intact.
        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);

        cleanup(pool, path).await;
    }

    #[tokio::test]
    async fn oversized_batch_is_rejected_by_event_count_and_body_limit() {
        let (app, pool, path) = setup_test_app("oversized").await;
        let dev = devices::create_device(&pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();

        let now = devices::now_utc_ms();
        let too_many: Vec<IngestEvent> = (1..=(MAX_BATCH_EVENTS as i64 + 1))
            .map(|seq| sample_event(seq, now - 1000))
            .collect();
        let body = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-1".to_owned(),
            events: too_many,
        })
        .unwrap();
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), body).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

        // Body larger than MAX_INGEST_BODY_BYTES is rejected by axum DefaultBodyLimit.
        let huge_body = vec![b' '; MAX_INGEST_BODY_BYTES + 128];
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), huge_body).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

        cleanup(pool, path).await;
    }

    #[tokio::test]
    async fn far_future_timestamp_is_flagged_and_batch_is_atomic() {
        let (app, pool, path) = setup_test_app("skew_and_atomic").await;
        let dev = devices::create_device(&pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();

        let now = devices::now_utc_ms();
        let far_future = now + FUTURE_SKEW_THRESHOLD_MS + 600_000;
        let skewed_batch = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-1".to_owned(),
            events: vec![sample_event(1, far_future)],
        })
        .unwrap();

        let (status, body) = post_ingest(&app, Some(&dev.plaintext_token), skewed_batch).await;
        assert_eq!(status, StatusCode::OK);
        let ack: IngestBatchResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(ack.accepted, 1);
        assert_eq!(ack.flagged_future_timestamps, 1);

        let (skew_flag, meta_str, raw_payload): (i64, String, String) =
            sqlx::query_as("SELECT e.clock_skew_flagged, e.metadata, r.payload FROM events e JOIN raw_events r ON r.id = e.raw_event_id;")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(skew_flag, 1);
        let meta: serde_json::Value = serde_json::from_str(&meta_str).unwrap();
        assert!(meta.get("_flags").is_none());
        assert!(!raw_payload.contains("future_timestamp"));

        // Atomicity: one valid event + one invalid event -> 400 and zero new rows.
        let mut bad_event = sample_event(3, now);
        bad_event.end_utc_ms = bad_event.start_utc_ms - 1;
        let atomic_fail = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-1".to_owned(),
            events: vec![sample_event(2, now - 1000), bad_event],
        })
        .unwrap();
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), atomic_fail).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Allow-list enforcement: window_title in app_focus rejected BEFORE writing raw_events.
        let mut disallowed_event = sample_event(4, now - 500);
        disallowed_event
            .metadata
            .insert("window_title".to_owned(), json!("Private Document"));
        let disallowed_batch = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-1".to_owned(),
            events: vec![disallowed_event],
        })
        .unwrap();
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), disallowed_batch).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (raw_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM raw_events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(raw_count, 1);

        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);

        cleanup(pool, path).await;
    }

    #[tokio::test]
    async fn daily_steps_ingest_is_idempotent_across_upward_downward_and_reinstall_batches() {
        let (app, pool, path) = setup_test_app("daily_steps_idempotent").await;
        let dev = devices::create_device(&pool, "a33-phone", DeviceKind::Phone)
            .await
            .unwrap();

        let day_start = 1_796_581_800_000i64; // 2026-12-07 00:00:00 +05:30
        let mk_steps = |seq: i64, end_ms: i64, count: f64| {
            let mut metadata = Map::new();
            metadata.insert(
                "origin_package".to_owned(),
                json!("com.sec.android.app.shealth"),
            );
            metadata.insert("granularity".to_owned(), json!("daily"));
            IngestEvent {
                seq,
                source: "phone".to_owned(),
                kind: "steps".to_owned(),
                start_utc_ms: day_start,
                end_utc_ms: end_ms,
                tz_offset_secs: 19800,
                value: Some(count),
                metadata,
            }
        };

        // Upward intraday syncs: 300 -> 510, then downward revision -> 480.
        for (seq, end_ms, count) in [
            (1, day_start + 3_600_000, 300.0),
            (2, day_start + 7_200_000, 510.0),
            (3, day_start + 10_800_000, 480.0),
        ] {
            let body = serde_json::to_vec(&IngestBatchRequest {
                epoch: "ep-1".to_owned(),
                events: vec![mk_steps(seq, end_ms, count)],
            })
            .unwrap();
            let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), body).await;
            assert_eq!(status, StatusCode::OK);
        }

        // Simulate app reinstall (fresh epoch) re-sending 480 AND an out-of-order stale 300 retry.
        let reinstall_body = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-reinstall".to_owned(),
            events: vec![
                mk_steps(1, day_start + 10_800_000, 480.0),
                mk_steps(2, day_start + 3_600_000, 300.0),
            ],
        })
        .unwrap();
        let (status, _) = post_ingest(&app, Some(&dev.plaintext_token), reinstall_body).await;
        assert_eq!(status, StatusCode::OK);

        let rows: Vec<(f64, i64)> = sqlx::query_as(
            "SELECT value, end_utc_ms FROM events WHERE device_id = ? AND kind = 'steps';",
        )
        .bind(&dev.id)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, 480.0);
        assert_eq!(rows[0].1, day_start + 10_800_000);

        cleanup(pool, path).await;
    }
}
