use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::{
    analytics::{self, AnalyticsQuery, AnalyticsSummaryResponse},
    devices,
    doomscroll::{self, DoomscrollQuery, DoomscrollResponse},
    queries::{
        self, ConnectorView, CoverageQuery, CoverageView, DeviceView, EventQuery, EventView,
    },
    sleep::{self, SleepQuery, SleepSummaryResponse},
};

#[derive(Debug, Serialize, Deserialize)]
pub struct EventsResponse {
    pub count: usize,
    pub events: Vec<EventView>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DevicesResponse {
    pub count: usize,
    pub devices: Vec<DeviceView>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CoverageResponse {
    pub count: usize,
    pub coverage: Vec<CoverageView>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ConnectorsResponse {
    pub count: usize,
    pub connectors: Vec<ConnectorView>,
}

#[derive(Debug, Serialize)]
struct ApiErrorBody {
    error: String,
}

pub struct ApiError;

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        tracing::error!(error = %err, "read API query failed");
        Self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiErrorBody {
                error: "internal server error".to_owned(),
            }),
        )
            .into_response()
    }
}

/// `GET /v1/events` — returns normalized events with optional time-range, source, device, and limit filters.
pub async fn get_events(
    State(pool): State<SqlitePool>,
    Query(filter): Query<EventQuery>,
) -> Result<Json<EventsResponse>, ApiError> {
    let events = queries::list_events(&pool, &filter).await?;
    Ok(Json(EventsResponse {
        count: events.len(),
        events,
    }))
}

/// `GET /v1/devices` — returns registered devices without exposing token hashes.
pub async fn get_devices(
    State(pool): State<SqlitePool>,
) -> Result<Json<DevicesResponse>, ApiError> {
    let devices = queries::list_device_views(&pool).await?;
    Ok(Json(DevicesResponse {
        count: devices.len(),
        devices,
    }))
}

/// `GET /v1/coverage` — returns daily coverage summary rows from the `coverage` cache table.
pub async fn get_coverage(
    State(pool): State<SqlitePool>,
    Query(filter): Query<CoverageQuery>,
) -> Result<Json<CoverageResponse>, ApiError> {
    let coverage = queries::list_coverage(&pool, &filter).await?;
    Ok(Json(CoverageResponse {
        count: coverage.len(),
        coverage,
    }))
}

/// `GET /v1/connectors` — returns health, error state, and backfill progress for pull connectors.
pub async fn get_connectors(
    State(pool): State<SqlitePool>,
) -> Result<Json<ConnectorsResponse>, ApiError> {
    let connectors = queries::list_connectors(&pool).await?;
    Ok(Json(ConnectorsResponse {
        count: connectors.len(),
        connectors,
    }))
}

/// `GET /v1/doomscroll` — detects phone feed-app stretches crossing the configured threshold.
pub async fn get_doomscroll(
    State(pool): State<SqlitePool>,
    Query(filter): Query<DoomscrollQuery>,
) -> Result<Json<DoomscrollResponse>, ApiError> {
    let (cfg, sessions) = doomscroll::detect_doomscroll_sessions(&pool, &filter).await?;
    Ok(Json(DoomscrollResponse {
        threshold_mins: cfg.threshold_mins,
        packages: cfg.packages,
        count: sessions.len(),
        sessions,
    }))
}

/// `GET /v1/sleep` — returns server-inferred overnight sleep estimates from screen-off intervals.
pub async fn get_sleep(
    State(pool): State<SqlitePool>,
    Query(filter): Query<SleepQuery>,
) -> Result<Json<SleepSummaryResponse>, ApiError> {
    let summary = sleep::compute_inferred_sleep(&pool, filter.days.unwrap_or(7)).await?;
    Ok(Json(summary))
}

/// `GET /v1/analytics` — returns deep focus, pickup/interruption load, late-screen, and 14d baselines.
pub async fn get_analytics(
    State(pool): State<SqlitePool>,
    Query(filter): Query<AnalyticsQuery>,
) -> Result<Json<AnalyticsSummaryResponse>, ApiError> {
    let summary = analytics::compute_cross_signal_analytics_opts(
        &pool,
        filter.day.as_deref(),
        filter.days.unwrap_or(14),
        filter.include_sleep_listens.unwrap_or(false),
    )
    .await?;
    Ok(Json(summary))
}

#[derive(Debug, Deserialize)]
pub struct PairClaimRequest {
    pub code: String,
    #[serde(default)]
    pub device_name: Option<String>,
}

fn check_pair_rate_limit(client_key: &str) -> bool {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
    };
    const WINDOW_MS: i64 = 60_000;
    const MAX_ATTEMPTS: usize = 20;

    static BUCKETS: OnceLock<Mutex<HashMap<String, Vec<i64>>>> = OnceLock::new();
    let map = BUCKETS.get_or_init(|| Mutex::new(HashMap::new()));
    let now = devices::now_utc_ms();
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let entries = guard.entry(client_key.to_owned()).or_default();
    entries.retain(|ts| now.saturating_sub(*ts) < WINDOW_MS);
    if entries.len() >= MAX_ATTEMPTS {
        return false;
    }
    entries.push(now);
    true
}

/// `POST /v1/pair/claim` — public, rate-limited endpoint that exchanges a single-use pairing code for a device bearer token.
pub async fn post_pair_claim(
    State(pool): State<SqlitePool>,
    headers: axum::http::HeaderMap,
    Json(req): Json<PairClaimRequest>,
) -> Response {
    let client_key = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("direct")
        .to_owned();
    if !check_pair_rate_limit(&client_key) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": "too many pairing attempts; try again in a minute" })),
        )
            .into_response();
    }

    match devices::claim_pairing_code(&pool, &req.code, req.device_name.as_deref()).await {
        Ok(claimed) => (StatusCode::OK, Json(claimed)).into_response(),
        Err(devices::PairClaimError::AlreadyUsed) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "pairing code has already been used" })),
        )
            .into_response(),
        Err(devices::PairClaimError::InvalidOrExpired) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid or expired pairing code" })),
        )
            .into_response(),
        Err(devices::PairClaimError::InvalidDeviceName) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid device name" })),
        )
            .into_response(),
        Err(devices::PairClaimError::Internal(err)) => {
            tracing::error!(error = %err, "pairing claim failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "internal server error" })),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, header},
    };
    use serde_json::{Map, json};
    use telemetry_core::{DeviceKind, IngestBatchRequest, IngestEvent};
    use tower::ServiceExt;

    use crate::{build_router, db, devices};

    async fn setup_app(name: &str) -> (axum::Router, SqlitePool, std::path::PathBuf) {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_api_test_{}_{}.db",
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

    async fn get_bytes(app: &axum::Router, uri: &str) -> (StatusCode, String) {
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn read_endpoints_and_dashboard_render_ingested_events_without_secrets() {
        let (app, pool, path) = setup_app("read_and_ui").await;
        let g15 = devices::create_device(&pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();
        let phone = devices::create_device(&pool, "a33", DeviceKind::Phone)
            .await
            .unwrap();

        let now = devices::now_utc_ms();
        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id IN (?, ?);")
            .bind(now - 60_000)
            .bind(&g15.id)
            .bind(&phone.id)
            .execute(&pool)
            .await
            .unwrap();
        let mut meta = Map::new();
        meta.insert("app".to_owned(), json!("wezterm"));
        let laptop_batch = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-g15".to_owned(),
            events: vec![IngestEvent {
                seq: 1,
                source: "laptop".to_owned(),
                kind: "app_focus".to_owned(),
                start_utc_ms: now - 10_000,
                end_utc_ms: now - 5_000,
                tz_offset_secs: 19800,
                value: Some(5.0),
                metadata: meta,
            }],
        })
        .unwrap();

        let req = Request::builder()
            .method("POST")
            .uri("/v1/ingest")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", g15.plaintext_token),
            )
            .body(Body::from(laptop_batch))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::OK
        );

        let phone_batch = serde_json::to_vec(&IngestBatchRequest {
            epoch: "ep-a33".to_owned(),
            events: vec![IngestEvent {
                seq: 1,
                source: "phone".to_owned(),
                kind: "screen_session".to_owned(),
                start_utc_ms: now - 2_000,
                end_utc_ms: now - 1_000,
                tz_offset_secs: 19800,
                value: Some(1.0),
                metadata: serde_json::json!({"package": "org.mozilla.firefox"})
                    .as_object()
                    .unwrap()
                    .clone(),
            }],
        })
        .unwrap();

        let req = Request::builder()
            .method("POST")
            .uri("/v1/ingest")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", phone.plaintext_token),
            )
            .body(Body::from(phone_batch))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::OK
        );

        // Verify /v1/coverage returns the derived coverage row computed automatically on ingest.
        let (status, cov_body) = get_bytes(&app, "/v1/coverage?device=g15").await;
        assert_eq!(status, StatusCode::OK);
        let cov_parsed: CoverageResponse = serde_json::from_str(&cov_body).unwrap();
        assert_eq!(cov_parsed.count, 1);
        assert_eq!(cov_parsed.coverage[0].observed_secs, 5);

        // Filter /v1/events by source and time window.
        let (status, body) = get_bytes(
            &app,
            &format!(
                "/v1/events?source=laptop&from_utc_ms={}&to_utc_ms={}",
                now - 15_000,
                now
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let parsed: EventsResponse = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed.count, 1);
        assert_eq!(parsed.events[0].device_name.as_deref(), Some("g15"));

        // Verify /v1/devices returns devices without token hashes or plaintext tokens.
        let (status, dev_body) = get_bytes(&app, "/v1/devices").await;
        assert_eq!(status, StatusCode::OK);
        assert!(!dev_body.contains(&g15.plaintext_token));
        assert!(!dev_body.contains("token_hash"));
        let dev_parsed: DevicesResponse = serde_json::from_str(&dev_body).unwrap();
        assert_eq!(dev_parsed.count, 2);

        // Verify vendored htmx.min.js is served from the binary.
        let (status, js_body) = get_bytes(&app, "/static/htmx.min.js").await;
        assert_eq!(status, StatusCode::OK);
        assert!(js_body.contains("htmx"));

        // Verify Maud dashboard renders both events and filter dropdowns, and partial filters cleanly.
        let (status, html) = get_bytes(&app, "/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Kairo"));
        assert!(html.contains("/static/htmx.min.js"));
        assert!(html.contains("wezterm"));
        assert!(html.contains("screen_session"));

        let (status, partial_html) = get_bytes(&app, "/partials/events?device=a33").await;
        assert_eq!(status, StatusCode::OK);
        assert!(partial_html.contains("screen_session"));
        assert!(!partial_html.contains("wezterm"));

        // Seed connector_state and a listen event to verify GET /v1/connectors + Music summary.
        sqlx::query(
            "INSERT INTO connector_state (connector, backfill_done, last_run_utc_ms, last_success_utc_ms, last_error, updated_at_utc_ms)
             VALUES ('listenbrainz', 1, ?, ?, NULL, ?);",
        )
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO raw_events (id, source, external_id, received_at_utc_ms, payload)
             VALUES ('raw-lb-1', 'listenbrainz', '1000:msid-1', ?, '{}');",
        )
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO events (id, raw_event_id, source, kind, external_id, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms)
             VALUES ('ev-lb-1', 'raw-lb-1', 'listenbrainz', 'listen', '1000:msid-1', ?, ?, 19800, 180.0, '{\"track_name\":\"Nutshell\",\"artist_name\":\"Alice In Chains\"}', ?);",
        )
        .bind(now - 60_000)
        .bind(now - 60_000 + 180_000)
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();

        let (status, conn_body) = get_bytes(&app, "/v1/connectors").await;
        assert_eq!(status, StatusCode::OK);
        let conn_parsed: ConnectorsResponse = serde_json::from_str(&conn_body).unwrap();
        assert_eq!(conn_parsed.count, 1);
        assert_eq!(conn_parsed.connectors[0].connector, "listenbrainz");
        assert!(conn_parsed.connectors[0].backfill_done);
        assert!(conn_parsed.connectors[0].last_error.is_none());

        let (status, ui_with_music) = get_bytes(&app, "/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(ui_with_music.contains("Music (ListenBrainz)"));
        assert!(ui_with_music.contains("Alice In Chains (1)"));
        assert!(ui_with_music.contains("Nutshell — Alice In Chains"));

        let (status, analytics_body) = get_bytes(&app, "/v1/analytics?days=14").await;
        assert_eq!(status, StatusCode::OK);
        let an_parsed: AnalyticsSummaryResponse = serde_json::from_str(&analytics_body).unwrap();
        assert_eq!(an_parsed.window_days, 14);

        cleanup(pool, path).await;
    }

    #[tokio::test]
    async fn read_api_errors_hide_database_details_from_clients() {
        let (app, pool, path) = setup_app("hidden_api_error").await;
        pool.close().await;

        let (status, body) = get_bytes(&app, "/v1/events").await;

        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["error"], "internal server error");
        assert!(!body.contains("PoolClosed"));

        cleanup(pool, path).await;
    }

    #[tokio::test]
    async fn pair_claim_endpoint_is_public_and_single_use() {
        let (app, pool, path) = setup_app("pair_claim_api").await;
        let created = devices::create_pairing_code(
            &pool,
            "my-phone",
            DeviceKind::Phone,
            devices::PAIRING_CODE_TTL_MS,
        )
        .await
        .unwrap();

        let claim_body = serde_json::json!({
            "code": created.code,
            "device_name": "a33-paired"
        })
        .to_string();

        let req = Request::builder()
            .method("POST")
            .uri("/v1/pair/claim")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(claim_body.clone()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["device_name"], "a33-paired");
        assert_eq!(parsed["device_kind"], "phone");
        assert!(parsed["bearer_token"].as_str().unwrap().starts_with("pth_"));

        // Second claim returns 409 Conflict.
        let req2 = Request::builder()
            .method("POST")
            .uri("/v1/pair/claim")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(claim_body))
            .unwrap();
        let resp2 = app.clone().oneshot(req2).await.unwrap();
        assert_eq!(resp2.status(), StatusCode::CONFLICT);

        cleanup(pool, path).await;
    }
}
