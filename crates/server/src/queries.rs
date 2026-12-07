use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};

use crate::{
    coverage::{PHONE_PENDING_SYNC_THRESHOLD_MS, UNEXPLAINED_GAP_THRESHOLD_MS},
    devices,
};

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
    pub device_kind: String,
    pub asleep_label: String,
    pub day: String,
    pub tz_offset_secs: i32,
    pub observed_secs: i64,
    pub asleep_secs: i64,
    pub paused_secs: i64,
    pub agent_stopped_secs: i64,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StepsSummary {
    pub steps_today: i64,
    pub steps_last_7d: i64,
    pub primary_origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryBreakdown {
    pub category: String,
    pub duration_secs: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HubRichOverview {
    pub laptop_categories: Vec<CategoryBreakdown>,
    pub laptop_input_secs: i64,
    pub laptop_battery_pct: Option<i64>,
    pub laptop_on_ac: Option<bool>,
    pub laptop_audio_playing: bool,
    pub laptop_mic_in_use: bool,
    pub laptop_net_rx_kb_s: Option<f64>,
    pub laptop_net_tx_kb_s: Option<f64>,
    pub laptop_disk_free_pct: Option<f64>,
    pub phone_notifications_today: i64,
    pub phone_battery_pct: Option<i64>,
    pub phone_is_charging: Option<bool>,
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
        "SELECT c.device_id, d.name AS device_name, d.kind AS device_kind,
                CASE WHEN d.kind = 'phone' THEN 'standby' ELSE 'device asleep/off' END AS asleep_label,
                c.day, c.tz_offset_secs,
                c.observed_secs, c.asleep_secs, c.paused_secs, c.agent_stopped_secs, c.missing_secs,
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

/// Computes local-day and 7-day phone step totals from `kind = 'steps'` events.
pub async fn get_steps_summary(pool: &SqlitePool) -> Result<StepsSummary, sqlx::Error> {
    let now_ms = devices::now_utc_ms();
    let since_7d_ms = now_ms.saturating_sub(7 * 86_400 * 1000);

    let (steps_today,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(CAST(SUM(COALESCE(value, 0)) AS INTEGER), 0)
         FROM events
         WHERE kind = 'steps'
           AND date((start_utc_ms / 1000) + tz_offset_secs, 'unixepoch')
             = date((? / 1000) + tz_offset_secs, 'unixepoch');",
    )
    .bind(now_ms)
    .fetch_one(pool)
    .await?;

    let (steps_last_7d,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(CAST(SUM(COALESCE(value, 0)) AS INTEGER), 0)
         FROM events
         WHERE kind = 'steps' AND start_utc_ms >= ?;",
    )
    .bind(since_7d_ms)
    .fetch_one(pool)
    .await?;

    let origin_row: Option<(String,)> = sqlx::query_as(
        "SELECT json_extract(metadata, '$.origin_package')
         FROM events
         WHERE kind = 'steps'
           AND json_extract(metadata, '$.origin_package') IS NOT NULL
         ORDER BY start_utc_ms DESC
         LIMIT 1;",
    )
    .fetch_optional(pool)
    .await?;

    Ok(StepsSummary {
        steps_today,
        steps_last_7d,
        primary_origin: origin_row.map(|r| r.0),
    })
}

/// Classifies Windows executable names purely server-side (no agent changes or browser titles needed).
pub fn classify_laptop_app(exe: &str) -> &'static str {
    let lower = exe.trim().to_ascii_lowercase();
    if lower == "(private)" {
        return "Private";
    }
    match lower.as_str() {
        "code.exe"
        | "cursor.exe"
        | "wezterm-gui.exe"
        | "windowsterminal.exe"
        | "wt.exe"
        | "powershell.exe"
        | "pwsh.exe"
        | "cmd.exe"
        | "idea64.exe"
        | "pycharm64.exe"
        | "studio64.exe"
        | "androidstudio64.exe"
        | "rustrover64.exe"
        | "devenv.exe"
        | "cargo.exe" => "Dev",
        "brave.exe" | "chrome.exe" | "msedge.exe" | "firefox.exe" | "zen.exe" | "vivaldi.exe"
        | "opera.exe" => "Browser",
        "discord.exe"
        | "slack.exe"
        | "teams.exe"
        | "ms-teams.exe"
        | "whatsapp.exe"
        | "telegram.exe"
        | "thunderbird.exe" => "Comms",
        "spotify.exe" | "vlc.exe" | "mpv.exe" | "steam.exe" | "steamwebhelper.exe" => "Media",
        _ => "Other",
    }
}

#[derive(Debug, FromRow)]
struct LaptopFocusRow {
    start_utc_ms: i64,
    end_utc_ms: i64,
    metadata: String,
}

/// Aggregates today's laptop app categories + latest laptop/phone power, audio, and ping metrics.
pub async fn get_hub_rich_overview(pool: &SqlitePool) -> Result<HubRichOverview, sqlx::Error> {
    let now_ms = devices::now_utc_ms();

    let focus_rows = sqlx::query_as::<_, LaptopFocusRow>(
        "SELECT start_utc_ms, end_utc_ms, metadata
         FROM events
         WHERE kind = 'app_focus'
           AND date((start_utc_ms / 1000) + tz_offset_secs, 'unixepoch')
             = date((? / 1000) + tz_offset_secs, 'unixepoch');",
    )
    .bind(now_ms)
    .fetch_all(pool)
    .await?;

    let mut cat_ms: HashMap<&'static str, i64> = HashMap::new();
    let mut input_secs_total = 0i64;
    for r in focus_rows {
        let dur = (r.end_utc_ms - r.start_utc_ms).max(0);
        if let Ok(meta) = serde_json::from_str::<Value>(&r.metadata) {
            let app = meta.get("app").and_then(Value::as_str).unwrap_or("");
            *cat_ms.entry(classify_laptop_app(app)).or_insert(0) += dur;
            if let Some(inp) = meta.get("input_active_secs").and_then(Value::as_i64) {
                input_secs_total += inp;
            }
        }
    }

    let mut laptop_categories: Vec<CategoryBreakdown> = cat_ms
        .into_iter()
        .filter(|(_, ms)| *ms >= 1000)
        .map(|(cat, ms)| CategoryBreakdown {
            category: cat.to_owned(),
            duration_secs: ms / 1000,
        })
        .collect();
    laptop_categories.sort_by(|a, b| b.duration_secs.cmp(&a.duration_secs));

    let latest_sys: Option<(String,)> = sqlx::query_as(
        "SELECT metadata FROM events WHERE kind = 'system_sample' ORDER BY start_utc_ms DESC LIMIT 1;",
    )
    .fetch_optional(pool)
    .await?;
    let sys_meta = latest_sys.and_then(|(s,)| serde_json::from_str::<Value>(&s).ok());

    let (phone_notifications_today,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(CAST(SUM(COALESCE(value, 0)) AS INTEGER), 0)
         FROM events
         WHERE kind = 'notification_summary'
           AND date((start_utc_ms / 1000) + tz_offset_secs, 'unixepoch')
             = date((? / 1000) + tz_offset_secs, 'unixepoch');",
    )
    .bind(now_ms)
    .fetch_one(pool)
    .await?;

    let latest_phone_bat: Option<(String,)> = sqlx::query_as(
        "SELECT metadata FROM events WHERE kind = 'battery_sample' ORDER BY start_utc_ms DESC LIMIT 1;",
    )
    .fetch_optional(pool)
    .await?;
    let phone_bat_meta = latest_phone_bat.and_then(|(s,)| serde_json::from_str::<Value>(&s).ok());

    Ok(HubRichOverview {
        laptop_categories,
        laptop_input_secs: input_secs_total,
        laptop_battery_pct: sys_meta
            .as_ref()
            .and_then(|v| v.get("battery_pct").and_then(Value::as_i64)),
        laptop_on_ac: sys_meta
            .as_ref()
            .and_then(|v| v.get("on_ac_power").and_then(Value::as_bool)),
        laptop_audio_playing: sys_meta
            .as_ref()
            .and_then(|v| v.get("audio_playing").and_then(Value::as_bool))
            .unwrap_or(false),
        laptop_mic_in_use: sys_meta
            .as_ref()
            .and_then(|v| v.get("mic_in_use").and_then(Value::as_bool))
            .unwrap_or(false),
        laptop_net_rx_kb_s: sys_meta
            .as_ref()
            .and_then(|v| v.get("net_rx_kb_s").and_then(Value::as_f64)),
        laptop_net_tx_kb_s: sys_meta
            .as_ref()
            .and_then(|v| v.get("net_tx_kb_s").and_then(Value::as_f64)),
        laptop_disk_free_pct: sys_meta
            .as_ref()
            .and_then(|v| v.get("disk_free_pct").and_then(Value::as_f64)),
        phone_notifications_today,
        phone_battery_pct: phone_bat_meta
            .as_ref()
            .and_then(|v| v.get("battery_pct").and_then(Value::as_i64)),
        phone_is_charging: phone_bat_meta
            .as_ref()
            .and_then(|v| v.get("is_charging").and_then(Value::as_bool)),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapKind {
    DeviceAsleepOrOff,
    PhoneStandby,
    Paused,
    AgentStopped,
    Unexplained,
}

#[derive(Debug, Clone)]
pub struct MergedEvent {
    pub event: EventView,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub segment_count: usize,
}

#[derive(Debug, Clone)]
pub enum TimelineItem {
    Event(MergedEvent),
    Gap {
        kind: GapKind,
        device_name: String,
        start_utc_ms: i64,
        end_utc_ms: i64,
        tz_offset_secs: i32,
    },
}

/// Merges consecutive `app_focus` chunks sharing `metadata.session_id` (60s flushes)
/// and inserts explicit gap markers whenever a device has no events for > 3x the sample interval.
pub fn build_timeline_items(events: &[EventView]) -> Vec<TimelineItem> {
    // 1. Merge app_focus segments by (device_id, session_id) while preserving newest-first order.
    let mut merged: Vec<MergedEvent> = Vec::with_capacity(events.len());
    let mut session_idx: HashMap<(String, String), usize> = HashMap::new();

    for ev in events {
        let session_id = if matches!(ev.kind.as_str(), "app_focus" | "screen_session") {
            ev.metadata
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        };

        if let (Some(dev_id), Some(sid)) = (&ev.device_id, session_id) {
            let key = (dev_id.clone(), sid);
            if let Some(&idx) = session_idx.get(&key) {
                let entry = &mut merged[idx];
                entry.start_utc_ms = entry.start_utc_ms.min(ev.start_utc_ms);
                entry.end_utc_ms = entry.end_utc_ms.max(ev.end_utc_ms);
                entry.segment_count += 1;
                continue;
            }
            let idx = merged.len();
            session_idx.insert(key, idx);
        }

        merged.push(MergedEvent {
            start_utc_ms: ev.start_utc_ms,
            end_utc_ms: ev.end_utc_ms,
            segment_count: 1,
            event: ev.clone(),
        });
    }

    // 2. Walk newest-first, tracking each device's earliest covered timestamp and lifecycle state
    //    to insert explicit Explained vs Unexplained gap cards (> UNEXPLAINED_GAP_THRESHOLD_MS).
    struct DeviceTracker {
        earliest_start_ms: i64,
        newer_state: Option<String>,
        newer_reason: Option<String>,
        device_label: String,
    }

    let mut per_device: HashMap<String, DeviceTracker> = HashMap::new();
    let mut out = Vec::with_capacity(merged.len());

    for item in merged {
        if let Some(dev_id) = &item.event.device_id {
            let label = item
                .event
                .device_name
                .clone()
                .unwrap_or_else(|| dev_id.clone());
            let (state, reason) = lifecycle_state_and_reason(&item.event);

            if let Some(tracker) = per_device.get_mut(dev_id) {
                let gap_ms = tracker.earliest_start_ms.saturating_sub(item.end_utc_ms);
                // Phones sync intermittently without 15s heartbeats; only gaps > 12h (or explicit standby/pause) show on phone timelines.
                let gap_threshold = if item.event.source == "phone" {
                    PHONE_PENDING_SYNC_THRESHOLD_MS
                } else {
                    UNEXPLAINED_GAP_THRESHOLD_MS
                };
                if gap_ms > gap_threshold {
                    let kind = classify_timeline_gap(
                        item.event.source == "phone",
                        state.as_deref(),
                        reason.as_deref(),
                        tracker.newer_state.as_deref(),
                        tracker.newer_reason.as_deref(),
                    );
                    out.push(TimelineItem::Gap {
                        kind,
                        device_name: tracker.device_label.clone(),
                        start_utc_ms: item.end_utc_ms,
                        end_utc_ms: tracker.earliest_start_ms,
                        tz_offset_secs: item.event.tz_offset_secs,
                    });
                }
                if item.start_utc_ms < tracker.earliest_start_ms {
                    tracker.earliest_start_ms = item.start_utc_ms;
                    tracker.newer_state = state;
                    tracker.newer_reason = reason;
                } else if tracker.newer_state.is_none() && state.is_some() {
                    tracker.newer_state = state;
                    tracker.newer_reason = reason;
                }
            } else {
                per_device.insert(
                    dev_id.clone(),
                    DeviceTracker {
                        earliest_start_ms: item.start_utc_ms,
                        newer_state: state,
                        newer_reason: reason,
                        device_label: label,
                    },
                );
            }
        }
        out.push(TimelineItem::Event(item));
    }

    out
}

fn classify_timeline_gap(
    is_phone: bool,
    older_state: Option<&str>,
    older_reason: Option<&str>,
    newer_state: Option<&str>,
    newer_reason: Option<&str>,
) -> GapKind {
    if is_phone
        && (matches!(older_state, Some("screen_off" | "shutdown" | "suspend"))
            || matches!(newer_state, Some("screen_on" | "unlocked" | "boot" | "resume")))
    {
        GapKind::PhoneStandby
    } else if matches!(older_state, Some("suspend" | "shutdown" | "screen_off"))
        || matches!(newer_state, Some("resume" | "boot" | "screen_on" | "unlocked"))
    {
        GapKind::DeviceAsleepOrOff
    } else if (older_state == Some("agent_stop") && older_reason == Some("paused"))
        || (newer_state == Some("agent_start") && newer_reason == Some("resumed"))
    {
        GapKind::Paused
    } else if older_state == Some("agent_stop") || newer_state == Some("agent_start") {
        GapKind::AgentStopped
    } else {
        GapKind::Unexplained
    }
}

fn lifecycle_state_and_reason(ev: &EventView) -> (Option<String>, Option<String>) {
    if matches!(ev.kind.as_str(), "device_lifecycle" | "screen_state") {
        (
            ev.metadata
                .get("state")
                .and_then(Value::as_str)
                .map(str::to_owned),
            ev.metadata
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
        )
    } else {
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mk_event(
        id: &str,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
        meta: Value,
    ) -> EventView {
        EventView {
            id: id.to_owned(),
            device_id: Some("dev1".to_owned()),
            device_name: Some("g15".to_owned()),
            epoch: Some("ep1".to_owned()),
            seq: Some(1),
            source: "laptop".to_owned(),
            kind: kind.to_owned(),
            external_id: None,
            start_utc_ms: start_ms,
            end_utc_ms: end_ms,
            tz_offset_secs: 19800,
            value: None,
            metadata: meta,
            clock_skew_flagged: false,
            created_at_utc_ms: end_ms,
        }
    }

    #[test]
    fn timeline_sums_60s_chunks_by_session_id_and_labels_explained_vs_unexplained_gaps() {
        // Newest-first order:
        // - 200_000..260_000 & 140_000..200_000: two 60s chunks for same session_id -> 120s merged!
        // - 20_000..140_000: 120s unexplained crash gap (> 45s) between 20_000 and 140_000!
        // - 10_000..20_000: system_sample at 20_000 after resume
        // - 0..20_000 -> no, 10_000 suspend .. 20_000? Let's make sleep gap 10_000..100_000 and crash 200_000..300_000.
        let events = vec![
            mk_event(
                "e5",
                "app_focus",
                360_000,
                420_000,
                json!({"app": "code.exe", "session_id": "s1", "closed_reason": "app_switch"}),
            ),
            mk_event(
                "e4",
                "app_focus",
                300_000,
                360_000,
                json!({"app": "code.exe", "session_id": "s1", "closed_reason": "flush"}),
            ),
            // Unexplained gap between e3 (end=200_000) and e4 (start=300_000): 100s > 45s
            mk_event("e3", "system_sample", 200_000, 200_000, json!({"cpu_pct": 10.0})),
            mk_event(
                "e2",
                "device_lifecycle",
                195_000,
                195_000,
                json!({"state": "resume"}),
            ),
            // Explained sleep gap between e1 (end=100_000) and e2 (start=195_000): 95s > 45s
            mk_event(
                "e1",
                "device_lifecycle",
                100_000,
                100_000,
                json!({"state": "suspend"}),
            ),
        ];

        let items = build_timeline_items(&events);

        // Merged s1 session card: 300_000..420_000 (120s, 2 segments)
        let TimelineItem::Event(merged_s1) = &items[0] else {
            panic!("expected merged app_focus first");
        };
        assert_eq!(merged_s1.start_utc_ms, 300_000);
        assert_eq!(merged_s1.end_utc_ms, 420_000);
        assert_eq!(merged_s1.segment_count, 2);

        // Next should be Unexplained gap (200_000..300_000)
        assert!(matches!(
            items[1],
            TimelineItem::Gap {
                kind: GapKind::Unexplained,
                start_utc_ms: 200_000,
                end_utc_ms: 300_000,
                ..
            }
        ));

        // Later between resume (195_000) and suspend (100_000) should be DeviceAsleepOrOff gap
        assert!(items.iter().any(|it| matches!(
            it,
            TimelineItem::Gap {
                kind: GapKind::DeviceAsleepOrOff,
                start_utc_ms: 100_000,
                end_utc_ms: 195_000,
                ..
            }
        )));

        // Also test agent_stop -> agent_start while OS stayed up renders GapKind::AgentStopped
        let stop_events = vec![
            mk_event(
                "s2",
                "device_lifecycle",
                200_000,
                200_000,
                json!({"state": "agent_start"}),
            ),
            mk_event(
                "s1",
                "device_lifecycle",
                100_000,
                100_000,
                json!({"state": "agent_stop", "reason": "clean_exit"}),
            ),
        ];
        let stop_items = build_timeline_items(&stop_events);
        assert!(stop_items.iter().any(|it| matches!(
            it,
            TimelineItem::Gap {
                kind: GapKind::AgentStopped,
                start_utc_ms: 100_000,
                end_utc_ms: 200_000,
                ..
            }
        )));

        // And paused -> resumed renders GapKind::Paused
        let paused_events = vec![
            mk_event(
                "p2",
                "device_lifecycle",
                200_000,
                200_000,
                json!({"state": "agent_start", "reason": "resumed"}),
            ),
            mk_event(
                "p1",
                "device_lifecycle",
                100_000,
                100_000,
                json!({"state": "agent_stop", "reason": "paused"}),
            ),
        ];
        let paused_items = build_timeline_items(&paused_events);
        assert!(paused_items.iter().any(|it| matches!(
            it,
            TimelineItem::Gap {
                kind: GapKind::Paused,
                start_utc_ms: 100_000,
                end_utc_ms: 200_000,
                ..
            }
        )));
    }

    #[test]
    fn classifies_laptop_exes_cleanly() {
        assert_eq!(classify_laptop_app("Code.exe"), "Dev");
        assert_eq!(classify_laptop_app("wezterm-gui.exe"), "Dev");
        assert_eq!(classify_laptop_app("brave.exe"), "Browser");
        assert_eq!(classify_laptop_app("Discord.exe"), "Comms");
        assert_eq!(classify_laptop_app("spotify.exe"), "Media");
        assert_eq!(classify_laptop_app("(private)"), "Private");
        assert_eq!(classify_laptop_app("explorer.exe"), "Other");
    }
}
