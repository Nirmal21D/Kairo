use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};

use crate::devices;

pub const DEFAULT_EVENT_LIMIT: i64 = 100;
pub const MAX_EVENT_LIMIT: i64 = 500;
pub const DEFAULT_COVERAGE_LIMIT: i64 = 90;
pub const MAX_COVERAGE_LIMIT: i64 = 365;

/// Shared filter parameters used by both `GET /v1/events` and the dashboard.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct EventQuery {
    #[serde(default)]
    pub from_utc_ms: Option<i64>,
    #[serde(default)]
    pub to_utc_ms: Option<i64>,
    #[serde(default)]
    pub source: Option<String>,
    /// Matches either `e.device_id` or `d.name`.
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

impl EventQuery {
    pub fn clamped_limit(&self) -> i64 {
        self.limit
            .unwrap_or(DEFAULT_EVENT_LIMIT)
            .clamp(1, MAX_EVENT_LIMIT)
    }

    pub fn clean_source(&self) -> Option<&str> {
        self.source.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn clean_device(&self) -> Option<&str> {
        self.device.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

#[derive(Debug, FromRow)]
struct RawEventRow {
    id: String,
    device_id: Option<String>,
    device_name: Option<String>,
    epoch: Option<String>,
    seq: Option<i64>,
    source: String,
    kind: String,
    external_id: Option<String>,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
    value: Option<f64>,
    metadata: String,
    clock_skew_flagged: i64,
    created_at_utc_ms: i64,
}

/// Normalized event projection returned by `GET /v1/events` and rendered on the dashboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventView {
    pub id: String,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub epoch: Option<String>,
    pub seq: Option<i64>,
    pub source: String,
    pub kind: String,
    pub external_id: Option<String>,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub tz_offset_secs: i32,
    pub value: Option<f64>,
    pub metadata: Value,
    pub clock_skew_flagged: bool,
    pub created_at_utc_ms: i64,
}

impl From<RawEventRow> for EventView {
    fn from(row: RawEventRow) -> Self {
        let metadata = serde_json::from_str(&row.metadata)
            .unwrap_or_else(|_| Value::Object(Default::default()));
        Self {
            id: row.id,
            device_id: row.device_id,
            device_name: row.device_name,
            epoch: row.epoch,
            seq: row.seq,
            source: row.source,
            kind: row.kind,
            external_id: row.external_id,
            start_utc_ms: row.start_utc_ms,
            end_utc_ms: row.end_utc_ms,
            tz_offset_secs: row.tz_offset_secs,
            value: row.value,
            metadata,
            clock_skew_flagged: row.clock_skew_flagged != 0,
            created_at_utc_ms: row.created_at_utc_ms,
        }
    }
}

/// Public device status projection returned by `GET /v1/devices` (never exposes `token_hash`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub token_prefix: String,
    pub last_epoch: Option<String>,
    pub last_seq: i64,
    pub last_seen_utc_ms: Option<i64>,
    pub revoked: bool,
}

/// Filter parameters for `GET /v1/coverage`.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct CoverageQuery {
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub from_day: Option<String>,
    #[serde(default)]
    pub to_day: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Daily coverage cache row returned by `GET /v1/coverage`.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct CoverageView {
    pub device_id: String,
    pub device_name: String,
    pub day: String,
    pub tz_offset_secs: i32,
    pub observed_secs: i64,
    pub asleep_secs: i64,
    pub missing_secs: i64,
    pub event_count: i64,
    pub updated_at_utc_ms: i64,
}

#[derive(Debug, FromRow)]
struct RawConnectorRow {
    connector: String,
    backfill_done: i64,
    last_run_utc_ms: Option<i64>,
    last_success_utc_ms: Option<i64>,
    last_error: Option<String>,
    updated_at_utc_ms: i64,
}

/// Health and cursor status for a pull/import connector returned by `GET /v1/connectors`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectorView {
    pub connector: String,
    pub backfill_done: bool,
    pub last_run_utc_ms: Option<i64>,
    pub last_success_utc_ms: Option<i64>,
    pub last_error: Option<String>,
    pub updated_at_utc_ms: i64,
}

/// Basic track-count summary for ListenBrainz listens (durations are approximate, so counts are shown).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MusicSummary {
    pub total_listens: i64,
    pub listens_last_24h: i64,
    pub top_artists: Vec<ArtistCount>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ArtistCount {
    pub artist_name: String,
    pub listen_count: i64,
}

/// Queries normalized events newest-first using optional time, source, and device filters.
pub async fn list_events(
    pool: &SqlitePool,
    filter: &EventQuery,
) -> Result<Vec<EventView>, sqlx::Error> {
    let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
        "SELECT e.id, e.device_id, d.name AS device_name, e.epoch, e.seq,
                e.source, e.kind, e.external_id, e.start_utc_ms, e.end_utc_ms,
                e.tz_offset_secs, e.value, e.metadata, e.clock_skew_flagged, e.created_at_utc_ms
         FROM events e
         LEFT JOIN devices d ON d.id = e.device_id
         WHERE 1 = 1",
    );

    if let Some(from) = filter.from_utc_ms {
        qb.push(" AND e.start_utc_ms >= ");
        qb.push_bind(from);
    }
    if let Some(to) = filter.to_utc_ms {
        qb.push(" AND e.start_utc_ms <= ");
        qb.push_bind(to);
    }
    if let Some(source) = filter.clean_source() {
        qb.push(" AND e.source = ");
        qb.push_bind(source.to_owned());
    }
    if let Some(device) = filter.clean_device() {
        qb.push(" AND (e.device_id = ");
        qb.push_bind(device.to_owned());
        qb.push(" OR d.name = ");
        qb.push_bind(device.to_owned());
        qb.push(")");
    }

    qb.push(" ORDER BY e.start_utc_ms DESC, e.id DESC LIMIT ");
    qb.push_bind(filter.clamped_limit());

    let rows = qb.build_query_as::<RawEventRow>().fetch_all(pool).await?;
    Ok(rows.into_iter().map(EventView::from).collect())
}

/// Returns distinct event sources currently present in `events` for dashboard filter dropdowns.
pub async fn list_distinct_sources(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT DISTINCT source FROM events ORDER BY source ASC;")
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(|(s,)| s).collect())
}

/// Lists all devices without exposing any secret hashes.
pub async fn list_device_views(pool: &SqlitePool) -> Result<Vec<DeviceView>, sqlx::Error> {
    let rows = devices::list_devices(pool).await?;
    Ok(rows
        .into_iter()
        .map(|d| DeviceView {
            id: d.id,
            name: d.name,
            kind: d.kind,
            token_prefix: d.token_prefix,
            last_epoch: d.last_epoch,
            last_seq: d.last_seq,
            last_seen_utc_ms: d.last_seen_utc_ms,
            revoked: d.revoked_at_utc_ms.is_some(),
        })
        .collect())
}

/// Queries the derived `coverage` cache table newest-day-first.
pub async fn list_coverage(
    pool: &SqlitePool,
    filter: &CoverageQuery,
) -> Result<Vec<CoverageView>, sqlx::Error> {
    let limit = filter
        .limit
        .unwrap_or(DEFAULT_COVERAGE_LIMIT)
        .clamp(1, MAX_COVERAGE_LIMIT);

    let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
        "SELECT c.device_id, d.name AS device_name, c.day, c.tz_offset_secs,
                c.observed_secs, c.asleep_secs, c.missing_secs,
                c.event_count, c.updated_at_utc_ms
         FROM coverage c
         JOIN devices d ON d.id = c.device_id
         WHERE 1 = 1",
    );

    if let Some(device) = filter.device.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        qb.push(" AND (c.device_id = ");
        qb.push_bind(device.to_owned());
        qb.push(" OR d.name = ");
        qb.push_bind(device.to_owned());
        qb.push(")");
    }
    if let Some(from_day) = filter
        .from_day
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        qb.push(" AND c.day >= ");
        qb.push_bind(from_day.to_owned());
    }
    if let Some(to_day) = filter
        .to_day
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        qb.push(" AND c.day <= ");
        qb.push_bind(to_day.to_owned());
    }

    qb.push(" ORDER BY c.day DESC, d.name ASC LIMIT ");
    qb.push_bind(limit);

    qb.build_query_as::<CoverageView>().fetch_all(pool).await
}

/// Lists all pull/import connectors and their health/backfill state.
pub async fn list_connectors(pool: &SqlitePool) -> Result<Vec<ConnectorView>, sqlx::Error> {
    let rows = sqlx::query_as::<_, RawConnectorRow>(
        "SELECT connector, backfill_done, last_run_utc_ms, last_success_utc_ms,
                last_error, updated_at_utc_ms
         FROM connector_state
         ORDER BY connector ASC;",
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| ConnectorView {
            connector: r.connector,
            backfill_done: r.backfill_done == 1,
            last_run_utc_ms: r.last_run_utc_ms,
            last_success_utc_ms: r.last_success_utc_ms,
            last_error: r.last_error,
            updated_at_utc_ms: r.updated_at_utc_ms,
        })
        .collect())
}

/// Computes basic listening totals and top artists from `kind = 'listen'` events.
pub async fn get_music_summary(pool: &SqlitePool) -> Result<MusicSummary, sqlx::Error> {
    let since_24h_ms = devices::now_utc_ms().saturating_sub(86_400 * 1000);

    let (total_listens,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM events WHERE kind = 'listen';")
            .fetch_one(pool)
            .await?;

    let (listens_last_24h,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM events WHERE kind = 'listen' AND start_utc_ms >= ?;",
    )
    .bind(since_24h_ms)
    .fetch_one(pool)
    .await?;

    let top_artists = sqlx::query_as::<_, ArtistCount>(
        "SELECT json_extract(metadata, '$.artist_name') AS artist_name,
                COUNT(*) AS listen_count
         FROM events
         WHERE kind = 'listen'
           AND json_extract(metadata, '$.artist_name') IS NOT NULL
         GROUP BY artist_name
         ORDER BY listen_count DESC, artist_name ASC
         LIMIT 5;",
    )
    .fetch_all(pool)
    .await?;

    Ok(MusicSummary {
        total_listens,
        listens_last_24h,
        top_artists,
    })
}
