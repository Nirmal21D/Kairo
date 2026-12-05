use std::{fmt, time::Duration};

use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqlitePool};
use tokio::sync::watch;
use ulid::Ulid;

use crate::devices;

pub const CONNECTOR_NAME: &str = "listenbrainz";
pub const DEFAULT_API_URL: &str = "https://api.listenbrainz.org";
pub const DEFAULT_POLL_SECS: u64 = 300;
pub const DEFAULT_TZ_OFFSET_SECS: i32 = 19800; // IST (+05:30)
pub const DEFAULT_OVERLAP_SECS: i64 = 86_400; // 24 hours for delayed offline scrobbles
const PAGE_COUNT: usize = 100;
const MAX_RETRIES: usize = 3;

/// Runtime configuration for the ListenBrainz pull connector.
#[derive(Clone)]
pub struct ListenBrainzConfig {
    pub username: String,
    pub token: Option<String>,
    pub api_url: String,
    pub poll_interval: Duration,
    pub tz_offset_secs: i32,
    pub overlap_secs: i64,
    pub base_backoff: Duration,
    pub inter_page_delay: Duration,
}

// Custom Debug ensures the token is never exposed even if config is logged with {:?}.
impl fmt::Debug for ListenBrainzConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListenBrainzConfig")
            .field("username", &self.username)
            .field(
                "token",
                &self.token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("api_url", &self.api_url)
            .field("poll_interval", &self.poll_interval)
            .field("tz_offset_secs", &self.tz_offset_secs)
            .field("overlap_secs", &self.overlap_secs)
            .finish()
    }
}

impl ListenBrainzConfig {
    /// Reads configuration from environment variables. Returns `None` if `LISTENBRAINZ_USER` is unset/empty.
    pub fn from_env() -> Result<Option<Self>, String> {
        let Ok(raw_user) = std::env::var("LISTENBRAINZ_USER") else {
            return Ok(None);
        };
        let username = raw_user.trim().to_owned();
        if username.is_empty() {
            return Ok(None);
        }

        let token = std::env::var("LISTENBRAINZ_TOKEN")
            .ok()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());

        let api_url = std::env::var("LISTENBRAINZ_API_URL")
            .ok()
            .map(|u| u.trim().trim_end_matches('/').to_owned())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| DEFAULT_API_URL.to_owned());

        let poll_secs: u64 = match std::env::var("LISTENBRAINZ_POLL_SECS") {
            Ok(v) if !v.trim().is_empty() => v
                .trim()
                .parse()
                .map_err(|_| format!("invalid LISTENBRAINZ_POLL_SECS '{v}'"))?,
            _ => DEFAULT_POLL_SECS,
        };

        let tz_offset_secs: i32 = match std::env::var("LISTENBRAINZ_TZ_OFFSET_SECS") {
            Ok(v) if !v.trim().is_empty() => v
                .trim()
                .parse()
                .map_err(|_| format!("invalid LISTENBRAINZ_TZ_OFFSET_SECS '{v}'"))?,
            _ => DEFAULT_TZ_OFFSET_SECS,
        };

        let overlap_secs: i64 = match std::env::var("LISTENBRAINZ_OVERLAP_SECS") {
            Ok(v) if !v.trim().is_empty() => v
                .trim()
                .parse()
                .map_err(|_| format!("invalid LISTENBRAINZ_OVERLAP_SECS '{v}'"))?,
            _ => DEFAULT_OVERLAP_SECS,
        };

        Ok(Some(Self {
            username,
            token,
            api_url,
            poll_interval: Duration::from_secs(poll_secs.max(10)),
            tz_offset_secs,
            overlap_secs: overlap_secs.max(0),
            base_backoff: Duration::from_secs(2),
            inter_page_delay: Duration::from_millis(350),
        }))
    }
}

/// Cursor persisted as JSON inside `connector_state.cursor`.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListenBrainzCursor {
    /// Highest `listened_at` (Unix seconds) proven contiguous down to the start of history.
    pub newest_ts: Option<i64>,
    /// Highest `listened_at` seen during an in-progress sweep before reaching the cutoff.
    pub pending_newest_ts: Option<i64>,
    /// Next `max_ts` value to resume backward pagination from if a sweep is interrupted.
    pub page_max_ts: Option<i64>,
}

#[derive(Debug, Clone, FromRow)]
struct ConnectorStateRow {
    cursor: Option<String>,
    backfill_done: i64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PollSummary {
    pub pages_fetched: usize,
    pub accepted: usize,
    pub duplicates: usize,
    pub skipped_malformed: usize,
    pub backfill_done: bool,
}

#[derive(Debug)]
struct ParsedListen {
    listened_at: i64,
    external_id: String,
    duration_ms: Option<i64>,
    metadata: Map<String, Value>,
    raw_json: String,
}

/// Spawns the background polling task until `shutdown` signals `true`.
pub fn spawn_poller(
    pool: SqlitePool,
    config: ListenBrainzConfig,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = Client::builder()
            .user_agent("personal-telemetry-hub/0.1")
            .timeout(Duration::from_secs(30))
            .build()
            .expect("failed to build reqwest client");

        tracing::info!(
            user = %config.username,
            api_url = %config.api_url,
            poll_secs = config.poll_interval.as_secs(),
            tz_offset_secs = config.tz_offset_secs,
            has_token = config.token.is_some(),
            "starting ListenBrainz poller"
        );

        let mut ticker = tokio::time::interval(config.poll_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    match sync_once(&pool, &client, &config).await {
                        Ok(summary) => {
                            tracing::info!(
                                pages = summary.pages_fetched,
                                accepted = summary.accepted,
                                duplicates = summary.duplicates,
                                skipped_malformed = summary.skipped_malformed,
                                backfill_done = summary.backfill_done,
                                "ListenBrainz sync completed"
                            );
                        }
                        Err(err) => {
                            tracing::error!(error = %err, "ListenBrainz sync failed");
                        }
                    }
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        tracing::info!("ListenBrainz poller shutting down");
                        break;
                    }
                }
            }
        }
    })
}

/// Runs one full backfill or catch-up sweep, persisting cursor progress after every page.
pub async fn sync_once(
    pool: &SqlitePool,
    client: &Client,
    config: &ListenBrainzConfig,
) -> Result<PollSummary, String> {
    let run_started_ms = devices::now_utc_ms();
    record_run_start(pool, run_started_ms)
        .await
        .map_err(|e| format!("failed to update connector_state start: {e}"))?;

    let res = run_sync_pages(pool, client, config).await;
    let finished_ms = devices::now_utc_ms();

    match &res {
        Ok(_) => {
            if let Err(e) = record_run_success(pool, finished_ms).await {
                tracing::warn!(error = %e, "failed to record connector_state success");
            }
        }
        Err(err_msg) => {
            if let Err(e) = record_run_error(pool, finished_ms, err_msg).await {
                tracing::warn!(error = %e, "failed to record connector_state error");
            }
        }
    }

    res
}

async fn run_sync_pages(
    pool: &SqlitePool,
    client: &Client,
    config: &ListenBrainzConfig,
) -> Result<PollSummary, String> {
    let state = load_state(pool)
        .await
        .map_err(|e| format!("failed to load connector_state: {e}"))?;
    let mut backfill_done = state.backfill_done == 1;
    let mut cursor: ListenBrainzCursor = state
        .cursor
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();

    // During steady-state catch-up, page backward until crossing newest_ts - overlap_secs.
    let cutoff_ts = if backfill_done {
        cursor
            .newest_ts
            .map(|newest| newest.saturating_sub(config.overlap_secs))
    } else {
        None
    };

    let mut summary = PollSummary {
        backfill_done,
        ..Default::default()
    };

    loop {
        let listens_raw = fetch_page_with_retry(client, config, cursor.page_max_ts).await?;
        summary.pages_fetched += 1;

        if listens_raw.is_empty() {
            finalize_sweep(&mut cursor, &mut backfill_done);
            save_progress(pool, &cursor, backfill_done, devices::now_utc_ms())
                .await
                .map_err(|e| format!("failed to save final cursor: {e}"))?;
            summary.backfill_done = backfill_done;
            break;
        }

        let mut valid_listens = Vec::with_capacity(listens_raw.len());
        let mut page_newest_ts: Option<i64> = None;
        let mut page_oldest_ts: Option<i64> = None;

        for (idx, item) in listens_raw.iter().enumerate() {
            match parse_listen(item) {
                Ok(parsed) => {
                    page_newest_ts =
                        Some(page_newest_ts.map_or(parsed.listened_at, |t| t.max(parsed.listened_at)));
                    page_oldest_ts =
                        Some(page_oldest_ts.map_or(parsed.listened_at, |t| t.min(parsed.listened_at)));
                    valid_listens.push(parsed);
                }
                Err(reason) => {
                    summary.skipped_malformed += 1;
                    tracing::warn!(index = idx, %reason, "skipping malformed ListenBrainz item");
                }
            }
        }

        if let Some(newest) = page_newest_ts {
            cursor.pending_newest_ts =
                Some(cursor.pending_newest_ts.map_or(newest, |cur| cur.max(newest)));
        }

        let reached_cutoff = match (cutoff_ts, page_oldest_ts) {
            (Some(cutoff), Some(oldest)) => oldest <= cutoff,
            _ => false,
        };
        let end_of_history = listens_raw.len() < PAGE_COUNT;

        // If every item on a full page was malformed, advance failsafe by stopping rather than looping forever.
        let next_max_ts = page_oldest_ts.filter(|&oldest| match cursor.page_max_ts {
            Some(prev) => oldest < prev,
            None => true,
        });

        let sweep_complete = reached_cutoff || end_of_history || next_max_ts.is_none();

        if sweep_complete {
            finalize_sweep(&mut cursor, &mut backfill_done);
        } else {
            cursor.page_max_ts = next_max_ts;
        }

        let (page_acc, page_dup) =
            persist_page_and_cursor(pool, &valid_listens, &cursor, backfill_done, config.tz_offset_secs)
                .await
                .map_err(|e| format!("failed to persist ListenBrainz page: {e}"))?;

        summary.accepted += page_acc;
        summary.duplicates += page_dup;
        summary.backfill_done = backfill_done;

        if sweep_complete {
            break;
        }

        if !config.inter_page_delay.is_zero() {
            tokio::time::sleep(config.inter_page_delay).await;
        }
    }

    Ok(summary)
}

fn finalize_sweep(cursor: &mut ListenBrainzCursor, backfill_done: &mut bool) {
    if let Some(pending) = cursor.pending_newest_ts.take() {
        cursor.newest_ts = Some(cursor.newest_ts.map_or(pending, |cur| cur.max(pending)));
    }
    cursor.page_max_ts = None;
    *backfill_done = true;
}

async fn fetch_page_with_retry(
    client: &Client,
    config: &ListenBrainzConfig,
    max_ts: Option<i64>,
) -> Result<Vec<Value>, String> {
    let url = format!("{}/1/user/{}/listens", config.api_url, config.username);

    for attempt in 0..=MAX_RETRIES {
        let mut req = client.get(&url).query(&[("count", PAGE_COUNT)]);
        if let Some(ts) = max_ts {
            req = req.query(&[("max_ts", ts)]);
        }
        if let Some(tok) = &config.token {
            req = req.header(reqwest::header::AUTHORIZATION, format!("Token {tok}"));
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("ListenBrainz HTTP request error: {}", e.without_url()))?;

        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            if attempt == MAX_RETRIES {
                return Err(format!(
                    "ListenBrainz HTTP {status} after {} retries",
                    MAX_RETRIES + 1
                ));
            }
            let wait = retry_delay(resp.headers(), config.base_backoff, attempt);
            tracing::warn!(%status, attempt, wait_ms = wait.as_millis() as u64, "backing off ListenBrainz poll");
            tokio::time::sleep(wait).await;
            continue;
        }

        if !status.is_success() {
            return Err(format!("ListenBrainz HTTP {status}"));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("invalid ListenBrainz JSON response: {e}"))?;

        let listens = body
            .get("payload")
            .and_then(|p| p.get("listens"))
            .and_then(Value::as_array)
            .ok_or_else(|| "ListenBrainz response missing payload.listens array".to_owned())?;

        return Ok(listens.clone());
    }

    Err("exhausted ListenBrainz retries".to_owned())
}

fn retry_delay(
    headers: &reqwest::header::HeaderMap,
    base_backoff: Duration,
    attempt: usize,
) -> Duration {
    let header_secs = headers
        .get("x-ratelimit-reset-in")
        .or_else(|| headers.get(reqwest::header::RETRY_AFTER))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    if let Some(secs) = header_secs {
        return Duration::from_secs(secs.min(60));
    }

    let mult = 1u32.checked_shl(attempt as u32).unwrap_or(8);
    base_backoff.saturating_mul(mult).min(Duration::from_secs(60))
}

fn parse_listen(item: &Value) -> Result<ParsedListen, String> {
    let obj = item
        .as_object()
        .ok_or_else(|| "listen entry is not a JSON object".to_owned())?;

    let listened_at = obj
        .get("listened_at")
        .and_then(Value::as_i64)
        .filter(|&ts| ts > 0)
        .ok_or_else(|| "missing or invalid listened_at".to_owned())?;

    let track_meta = obj
        .get("track_metadata")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing track_metadata object".to_owned())?;

    let track_name = track_meta
        .get("track_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing track_metadata.track_name".to_owned())?;

    let artist_name = track_meta
        .get("artist_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing track_metadata.artist_name".to_owned())?;

    let release_name = track_meta
        .get("release_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let recording_msid = obj
        .get("recording_msid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let additional = track_meta
        .get("additional_info")
        .and_then(Value::as_object);

    let duration_ms = extract_duration_ms(track_meta, additional);
    let recording_mbid = additional
        .and_then(|a| a.get("recording_mbid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let submission_client = additional
        .and_then(|a| a.get("submission_client"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let external_id = match recording_msid {
        Some(msid) => format!("{listened_at}:{msid}"),
        None => {
            let hash_hex = fallback_track_hash(artist_name, track_name, release_name.unwrap_or(""));
            format!("{listened_at}:sha-{hash_hex}")
        }
    };

    let mut metadata = Map::new();
    metadata.insert("track_name".to_owned(), Value::String(track_name.to_owned()));
    metadata.insert(
        "artist_name".to_owned(),
        Value::String(artist_name.to_owned()),
    );
    if let Some(release) = release_name {
        metadata.insert("release_name".to_owned(), Value::String(release.to_owned()));
    }
    if let Some(msid) = recording_msid {
        metadata.insert("recording_msid".to_owned(), Value::String(msid.to_owned()));
    }
    if let Some(mbid) = recording_mbid {
        metadata.insert("recording_mbid".to_owned(), Value::String(mbid.to_owned()));
    }
    if let Some(client_name) = submission_client {
        metadata.insert(
            "submission_client".to_owned(),
            Value::String(client_name.to_owned()),
        );
    }
    if duration_ms.is_some() {
        metadata.insert("duration_approximate".to_owned(), Value::Bool(true));
    }

    let raw_json = serde_json::to_string(item).map_err(|e| format!("JSON serialize error: {e}"))?;

    Ok(ParsedListen {
        listened_at,
        external_id,
        duration_ms,
        metadata,
        raw_json,
    })
}

fn extract_duration_ms(
    track_meta: &Map<String, Value>,
    additional: Option<&Map<String, Value>>,
) -> Option<i64> {
    track_meta
        .get("duration_ms")
        .and_then(Value::as_i64)
        .or_else(|| additional.and_then(|a| a.get("duration_ms")).and_then(Value::as_i64))
        .or_else(|| {
            additional
                .and_then(|a| a.get("duration"))
                .and_then(Value::as_i64)
                .map(|secs| secs.saturating_mul(1000))
        })
        .filter(|&ms| ms >= 0)
}

fn fallback_track_hash(artist: &str, track: &str, release: &str) -> String {
    use std::fmt::Write;
    let mut hasher = Sha256::new();
    hasher.update(artist.as_bytes());
    hasher.update([0]);
    hasher.update(track.as_bytes());
    hasher.update([0]);
    hasher.update(release.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

async fn load_state(pool: &SqlitePool) -> Result<ConnectorStateRow, sqlx::Error> {
    let row: Option<ConnectorStateRow> = sqlx::query_as(
        "SELECT cursor, backfill_done FROM connector_state WHERE connector = ?;",
    )
    .bind(CONNECTOR_NAME)
    .fetch_optional(pool)
    .await?;

    Ok(row.unwrap_or(ConnectorStateRow {
        cursor: None,
        backfill_done: 0,
    }))
}

async fn record_run_start(pool: &SqlitePool, now_ms: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO connector_state (connector, last_run_utc_ms, updated_at_utc_ms)
         VALUES (?, ?, ?)
         ON CONFLICT(connector) DO UPDATE SET
            last_run_utc_ms = excluded.last_run_utc_ms,
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(CONNECTOR_NAME)
    .bind(now_ms)
    .bind(now_ms)
    .execute(pool)
    .await?;
    Ok(())
}

async fn record_run_success(pool: &SqlitePool, now_ms: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE connector_state
         SET last_success_utc_ms = ?, last_error = NULL, updated_at_utc_ms = ?
         WHERE connector = ?;",
    )
    .bind(now_ms)
    .bind(now_ms)
    .bind(CONNECTOR_NAME)
    .execute(pool)
    .await?;
    Ok(())
}

async fn record_run_error(
    pool: &SqlitePool,
    now_ms: i64,
    err_msg: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE connector_state
         SET last_error = ?, updated_at_utc_ms = ?
         WHERE connector = ?;",
    )
    .bind(err_msg)
    .bind(now_ms)
    .bind(CONNECTOR_NAME)
    .execute(pool)
    .await?;
    Ok(())
}

async fn save_progress(
    pool: &SqlitePool,
    cursor: &ListenBrainzCursor,
    backfill_done: bool,
    now_ms: i64,
) -> Result<(), sqlx::Error> {
    let cursor_json = serde_json::to_string(cursor).unwrap_or_else(|_| "{}".to_owned());
    sqlx::query(
        "INSERT INTO connector_state (connector, cursor, backfill_done, updated_at_utc_ms)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(connector) DO UPDATE SET
            cursor = excluded.cursor,
            backfill_done = excluded.backfill_done,
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(CONNECTOR_NAME)
    .bind(cursor_json)
    .bind(i64::from(backfill_done))
    .bind(now_ms)
    .execute(pool)
    .await?;
    Ok(())
}

async fn persist_page_and_cursor(
    pool: &SqlitePool,
    listens: &[ParsedListen],
    cursor: &ListenBrainzCursor,
    backfill_done: bool,
    tz_offset_secs: i32,
) -> Result<(usize, usize), sqlx::Error> {
    let now_ms = devices::now_utc_ms();
    let mut tx = pool.begin().await?;
    let mut accepted = 0usize;
    let mut duplicates = 0usize;

    for listen in listens {
        let raw_id = Ulid::new().to_string();
        let raw_res = sqlx::query(
            "INSERT INTO raw_events (id, source, external_id, received_at_utc_ms, payload)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT DO NOTHING;",
        )
        .bind(&raw_id)
        .bind(CONNECTOR_NAME)
        .bind(&listen.external_id)
        .bind(now_ms)
        .bind(&listen.raw_json)
        .execute(&mut *tx)
        .await?;

        if raw_res.rows_affected() == 0 {
            duplicates += 1;
            continue;
        }

        let start_utc_ms = listen.listened_at.saturating_mul(1000);
        let end_utc_ms = start_utc_ms.saturating_add(listen.duration_ms.unwrap_or(0));
        let value = listen.duration_ms.map(|ms| ms as f64 / 1000.0);
        let meta_json =
            serde_json::to_string(&listen.metadata).unwrap_or_else(|_| "{}".to_owned());
        let event_id = Ulid::new().to_string();

        sqlx::query(
            "INSERT INTO events (
                id, raw_event_id, source, kind, external_id,
                start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms
             )
             VALUES (?, ?, ?, 'listen', ?, ?, ?, ?, ?, ?, ?);",
        )
        .bind(&event_id)
        .bind(&raw_id)
        .bind(CONNECTOR_NAME)
        .bind(&listen.external_id)
        .bind(start_utc_ms)
        .bind(end_utc_ms)
        .bind(tz_offset_secs)
        .bind(value)
        .bind(&meta_json)
        .bind(now_ms)
        .execute(&mut *tx)
        .await?;

        accepted += 1;
    }

    let cursor_json = serde_json::to_string(cursor).unwrap_or_else(|_| "{}".to_owned());
    sqlx::query(
        "INSERT INTO connector_state (connector, cursor, backfill_done, updated_at_utc_ms)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(connector) DO UPDATE SET
            cursor = excluded.cursor,
            backfill_done = excluded.backfill_done,
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(CONNECTOR_NAME)
    .bind(cursor_json)
    .bind(i64::from(backfill_done))
    .bind(now_ms)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok((accepted, duplicates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use axum::{
        Json, Router,
        extract::{Path, Query, State},
        http::HeaderMap,
        response::IntoResponse,
        routing::get,
    };
    use serde_json::json;
    use tokio::net::TcpListener;

    use crate::db;

    #[derive(Debug, Deserialize)]
    struct ListensQuery {
        max_ts: Option<i64>,
        count: Option<usize>,
    }

    type MockHandler = Arc<
        Mutex<Box<dyn FnMut(Option<i64>, usize, &HeaderMap) -> (StatusCode, Vec<(String, String)>, Value) + Send>>,
    >;

    async fn spawn_mock_lb(
        handler: impl FnMut(Option<i64>, usize, &HeaderMap) -> (StatusCode, Vec<(String, String)>, Value)
            + Send
            + 'static,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let shared: MockHandler = Arc::new(Mutex::new(Box::new(handler)));
        let app = Router::new()
            .route(
                "/1/user/{username}/listens",
                get(
                    |Path(_username): Path<String>,
                     Query(q): Query<ListensQuery>,
                     headers: HeaderMap,
                     State(h): State<MockHandler>| async move {
                        let (status, resp_headers, body) = {
                            let mut guard = h.lock().unwrap();
                            guard(q.max_ts, q.count.unwrap_or(100), &headers)
                        };
                        let mut res = (status, Json(body)).into_response();
                        for (k, v) in resp_headers {
                            if let (Ok(name), Ok(val)) = (
                                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                                reqwest::header::HeaderValue::from_str(&v),
                            ) {
                                res.headers_mut().insert(name, val);
                            }
                        }
                        res
                    },
                ),
            )
            .with_state(shared);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), handle)
    }

    async fn setup_test_db(name: &str) -> (SqlitePool, std::path::PathBuf) {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_lb_test_{}_{}.db",
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        (pool, path)
    }

    async fn cleanup_db(pool: SqlitePool, path: std::path::PathBuf) {
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    fn test_config(api_url: String, token: Option<&str>) -> ListenBrainzConfig {
        ListenBrainzConfig {
            username: "Nirmal21".to_owned(),
            token: token.map(str::to_owned),
            api_url,
            poll_interval: Duration::from_secs(300),
            tz_offset_secs: DEFAULT_TZ_OFFSET_SECS,
            overlap_secs: 86_400,
            base_backoff: Duration::from_millis(5),
            inter_page_delay: Duration::ZERO,
        }
    }

    fn make_listen(ts: i64, msid: Option<&str>, track: &str, artist: &str) -> Value {
        let mut obj = json!({
            "listened_at": ts,
            "track_metadata": {
                "track_name": track,
                "artist_name": artist,
                "release_name": "Test Album",
                "duration_ms": 180000,
                "additional_info": {
                    "submission_client": "Metrolist"
                }
            }
        });
        if let Some(m) = msid {
            obj["recording_msid"] = Value::String(m.to_owned());
        }
        obj
    }

    #[tokio::test]
    async fn backfill_resumes_after_interruption() {
        let (pool, path) = setup_test_db("backfill_resume").await;

        // 120 listens: timestamps 1200 down to 1081 (2 pages since PAGE_COUNT=100).
        let all_listens: Vec<Value> = (1081..=1200)
            .rev()
            .map(|ts| make_listen(ts, Some(&format!("msid-{ts}")), &format!("Track {ts}"), "Artist"))
            .collect();

        let call_num = Arc::new(Mutex::new(0usize));
        let call_num_clone = call_num.clone();
        let listens_clone = all_listens.clone();

        let (api_url, server_handle) = spawn_mock_lb(move |max_ts, count, _headers| {
            let mut n = call_num_clone.lock().unwrap();
            *n += 1;
            // Fail the 2nd HTTP call (first attempt at page 2) with 500 to simulate interruption.
            if *n >= 2 && *n <= 5 {
                return (StatusCode::INTERNAL_SERVER_ERROR, vec![], json!({"error": "boom"}));
            }
            let filtered: Vec<Value> = listens_clone
                .iter()
                .filter(|v| {
                    let ts = v["listened_at"].as_i64().unwrap();
                    max_ts.is_none_or(|m| ts < m)
                })
                .take(count)
                .cloned()
                .collect();
            (StatusCode::OK, vec![], json!({ "payload": { "listens": filtered } }))
        })
        .await;

        let client = Client::new();
        let cfg = test_config(api_url, Some("tok-1"));

        // Run 1: page 1 (100 items) commits, page 2 fails -> error saved, backfill_done stays 0.
        let err = sync_once(&pool, &client, &cfg).await.unwrap_err();
        assert!(err.contains("500"));

        let (ev_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(ev_count, 100);

        let state = load_state(&pool).await.unwrap();
        assert_eq!(state.backfill_done, 0);
        let saved_cursor: ListenBrainzCursor =
            serde_json::from_str(state.cursor.as_deref().unwrap()).unwrap();
        assert_eq!(saved_cursor.page_max_ts, Some(1101));

        // Run 2: resumes directly from page_max_ts=1101 and finishes remaining 20 listens.
        let summary = sync_once(&pool, &client, &cfg).await.unwrap();
        assert_eq!(summary.accepted, 20);
        assert_eq!(summary.duplicates, 0);
        assert!(summary.backfill_done);

        let (ev_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM events;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(ev_count, 120);

        let state_after = load_state(&pool).await.unwrap();
        assert_eq!(state_after.backfill_done, 1);
        let final_cursor: ListenBrainzCursor =
            serde_json::from_str(state_after.cursor.as_deref().unwrap()).unwrap();
        assert_eq!(final_cursor.newest_ts, Some(1200));
        assert_eq!(final_cursor.page_max_ts, None);

        server_handle.abort();
        cleanup_db(pool, path).await;
    }

    #[tokio::test]
    async fn duplicate_listens_and_24h_overlap_catch_delayed_scrobbles_and_paginate() {
        let (pool, path) = setup_test_db("overlap_and_dupes").await;

        // Seed initial state: backfill_done=1 with newest_ts=100_000.
        // Overlap cutoff = 100_000 - 86_400 = 13_600.
        save_progress(
            &pool,
            &ListenBrainzCursor {
                newest_ts: Some(100_000),
                pending_newest_ts: None,
                page_max_ts: None,
            },
            true,
            1000,
        )
        .await
        .unwrap();

        // Delayed offline scrobble at ts=95_000 (inside 24h overlap) + 110 new listens (100_001..=100_110)
        // forcing steady-state catch-up to paginate across 2 pages!
        let mut all: Vec<Value> = (100_001..=100_110)
            .rev()
            .map(|ts| make_listen(ts, Some(&format!("m-{ts}")), &format!("New {ts}"), "Artist"))
            .collect();
        all.push(make_listen(95_000, Some("m-delayed"), "Offline Track", "Artist"));
        all.push(make_listen(10_000, Some("m-old"), "Older Than Cutoff", "Artist"));

        let all_clone = all.clone();
        let (api_url, server_handle) = spawn_mock_lb(move |max_ts, count, _headers| {
            let filtered: Vec<Value> = all_clone
                .iter()
                .filter(|v| {
                    let ts = v["listened_at"].as_i64().unwrap();
                    max_ts.is_none_or(|m| ts < m)
                })
                .take(count)
                .cloned()
                .collect();
            (StatusCode::OK, vec![], json!({ "payload": { "listens": filtered } }))
        })
        .await;

        let client = Client::new();
        let cfg = test_config(api_url, None);

        // First catch-up sweep: fetches page 1 (100 items) + page 2 (12 items, crosses cutoff 13_600).
        let s1 = sync_once(&pool, &client, &cfg).await.unwrap();
        assert_eq!(s1.pages_fetched, 2);
        assert_eq!(s1.accepted, 112);
        assert_eq!(s1.duplicates, 0);

        // Re-running immediately deduplicates all 112 listens.
        let s2 = sync_once(&pool, &client, &cfg).await.unwrap();
        assert_eq!(s2.accepted, 0);
        assert_eq!(s2.duplicates, 112);

        // Verify IST default tz_offset_secs = 19800 was applied.
        let (tz,): (i32,) = sqlx::query_as("SELECT tz_offset_secs FROM events LIMIT 1;")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(tz, DEFAULT_TZ_OFFSET_SECS);

        server_handle.abort();
        cleanup_db(pool, path).await;
    }

    #[tokio::test]
    async fn rate_limit_429_backs_off_and_recovers() {
        let (pool, path) = setup_test_db("rate_limit").await;
        let calls = Arc::new(Mutex::new(0usize));
        let calls_clone = calls.clone();

        let (api_url, server_handle) = spawn_mock_lb(move |_max_ts, _count, _headers| {
            let mut n = calls_clone.lock().unwrap();
            *n += 1;
            if *n <= 2 {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    vec![("x-ratelimit-reset-in".to_owned(), "0".to_owned())],
                    json!({"error": "slow down"}),
                );
            }
            (
                StatusCode::OK,
                vec![],
                json!({
                    "payload": {
                        "listens": [make_listen(5000, Some("msid-ok"), "Recovered Song", "Artist")]
                    }
                }),
            )
        })
        .await;

        let client = Client::new();
        let cfg = test_config(api_url, None);
        let summary = sync_once(&pool, &client, &cfg).await.unwrap();
        assert_eq!(summary.accepted, 1);
        assert_eq!(*calls.lock().unwrap(), 3);

        server_handle.abort();
        cleanup_db(pool, path).await;
    }

    #[tokio::test]
    async fn missing_msid_fallback_and_malformed_item_skipped_without_failing_page() {
        let (pool, path) = setup_test_db("msid_and_malformed").await;

        let page = vec![
            // Valid listen WITHOUT recording_msid -> uses deterministic SHA fallback external_id
            make_listen(2000, None, "No MSID Song", "Some Artist"),
            // Malformed listen (missing track_name) -> skipped with warning, page still succeeds
            json!({
                "listened_at": 1900,
                "track_metadata": {
                    "artist_name": "Broken"
                }
            }),
            // Valid listen WITH recording_msid
            make_listen(1800, Some("msid-good"), "Good Song", "Good Artist"),
        ];

        let page_clone = page.clone();
        let (api_url, server_handle) = spawn_mock_lb(move |max_ts, _count, _headers| {
            if max_ts.is_some() {
                return (StatusCode::OK, vec![], json!({ "payload": { "listens": [] } }));
            }
            (StatusCode::OK, vec![], json!({ "payload": { "listens": page_clone } }))
        })
        .await;

        let client = Client::new();
        let cfg = test_config(api_url, None);
        let summary = sync_once(&pool, &client, &cfg).await.unwrap();
        assert_eq!(summary.accepted, 2);
        assert_eq!(summary.skipped_malformed, 1);

        let ext_ids: Vec<(String,)> =
            sqlx::query_as("SELECT external_id FROM events ORDER BY start_utc_ms DESC;")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(ext_ids[0].0.starts_with("2000:sha-"));
        assert_eq!(ext_ids[1].0, "1800:msid-good");

        server_handle.abort();
        cleanup_db(pool, path).await;
    }

    #[tokio::test]
    async fn token_never_appears_in_logs_even_on_errors_or_debug_formatting() {
        #[derive(Clone)]
        struct BufWriter(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for BufWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufWriter {
            type Writer = BufWriter;
            fn make_writer(&'a self) -> Self::Writer {
                self.clone()
            }
        }

        let secret = "super-secret-lb-token-xyz";
        let log_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_writer(BufWriter(log_buf.clone()))
            .with_ansi(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let (pool, path) = setup_test_db("no_token_logs").await;
        let seen_auth = Arc::new(Mutex::new(None::<String>));
        let seen_auth_clone = seen_auth.clone();

        let (api_url, server_handle) = spawn_mock_lb(move |_max_ts, _count, headers| {
            let auth = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            *seen_auth_clone.lock().unwrap() = auth;
            (StatusCode::UNAUTHORIZED, vec![], json!({"error": "bad token"}))
        })
        .await;

        let cfg = test_config(api_url, Some(secret));
        tracing::info!(?cfg, "starting test sync");

        let client = Client::new();
        let err = sync_once(&pool, &client, &cfg).await.unwrap_err();
        tracing::error!(error = %err, "sync failed in test");

        // Confirm header was actually sent to the server, while logs and DB error never contain the secret.
        assert_eq!(
            seen_auth.lock().unwrap().as_deref(),
            Some("Token super-secret-lb-token-xyz")
        );

        let logs = String::from_utf8(log_buf.lock().unwrap().clone()).unwrap();
        assert!(!logs.contains(secret), "token leaked into tracing logs!");
        assert!(logs.contains("[REDACTED]"));

        let (db_err,): (Option<String>,) =
            sqlx::query_as("SELECT last_error FROM connector_state WHERE connector = 'listenbrainz';")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!db_err.unwrap_or_default().contains(secret));

        server_handle.abort();
        cleanup_db(pool, path).await;
    }
}
