use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};
use time::{Date, Duration, OffsetDateTime, UtcOffset, format_description};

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
    pub likely_asleep_excluded: i64,
    pub include_sleep_listens: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppDuration {
    pub name: String,
    pub category: String,
    pub duration_secs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DayTrendPoint {
    pub day: String,
    pub short_label: String,
    pub laptop_focus_secs: i64,
    pub phone_screen_secs: i64,
    pub sleep_secs: i64,
    pub steps: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwimLane {
    Rest,
    Laptop,
    Phone,
    Calendar,
}

#[derive(Debug, Clone)]
pub struct SlowdownCulprit {
    pub utc_ms: i64,
    pub reason: String,
    pub cpu_pct: f64,
    pub gpu_pct: Option<f64>,
    pub top_proc: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct HealthSummaryView {
    pub distance_m: Option<f64>,
    pub active_kcal: Option<f64>,
    pub exercise_mins: Option<i64>,
    pub exercise_type: Option<String>,
    pub hc_sleep_mins: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct CodeActivityView {
    pub commits: i64,
    pub prs_opened: i64,
    pub prs_merged: i64,
    pub repos_count: i64,
}

pub fn classify_browser_domain(domain: &str) -> &'static str {
    let d = domain.trim().to_ascii_lowercase();
    if d.contains("github.com")
        || d.contains("gitlab.com")
        || d.contains("docs.rs")
        || d.contains("crates.io")
        || d.contains("stackoverflow.com")
        || d.contains("developer.")
        || d == "localhost"
        || d.starts_with("127.0.0.1")
    {
        "Dev / Docs"
    } else if d.contains("youtube.com")
        || d.contains("youtu.be")
        || d.contains("reddit.com")
        || d.contains("instagram.com")
        || d.contains("x.com")
        || d.contains("twitter.com")
        || d.contains("twitch.tv")
        || d.contains("netflix.com")
    {
        "Video / Social"
    } else {
        "Web"
    }
}

#[derive(Debug, Clone)]
pub struct SwimlaneBlock {
    pub lane: SwimLane,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub category: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct DayInsights {
    pub day: String,
    pub prev_day: String,
    pub next_day: String,
    pub is_today: bool,
    pub tz_offset_secs: i32,
    pub day_start_utc_ms: i64,
    pub day_end_utc_ms: i64,
    pub now_utc_ms: i64,
    pub laptop_focus_secs: i64,
    pub laptop_input_secs: i64,
    pub laptop_categories: Vec<CategoryBreakdown>,
    pub laptop_top_apps: Vec<AppDuration>,
    pub phone_screen_secs: i64,
    pub phone_notifications: i64,
    pub phone_top_apps: Vec<AppDuration>,
    pub phone_notif_apps: Vec<(String, i64)>,
    pub steps_day: i64,
    pub steps_origin: Option<String>,
    pub sleep_secs: i64,
    pub sleep_window: Option<(i64, i64, bool, String)>,
    pub sleep_summary: crate::sleep::SleepSummaryResponse,
    pub music_listens_day: i64,
    pub music_likely_asleep_day: i64,
    pub music_recent_tracks: Vec<(String, String)>,
    pub trends_7d: Vec<DayTrendPoint>,
    pub swimlane: Vec<SwimlaneBlock>,
    pub listen_marks: Vec<(i64, String)>,
    pub cpu_sparkline: Vec<f64>,
    pub gpu_sparkline: Vec<f64>,
    pub gpu_latest: Option<(f64, Option<f64>)>,
    pub laptop_docked: Option<bool>,
    pub slowdown_culprits: Vec<SlowdownCulprit>,
    pub browser_domains: Vec<AppDuration>,
    pub health_summary: Option<HealthSummaryView>,
    pub code_activity: Option<CodeActivityView>,
    pub ram_latest_mb: Option<(f64, f64)>,
    pub temp_latest_c: Option<f64>,
    pub agent_cpu_latest_pct: Option<f64>,
    pub agent_ram_latest_mb: Option<f64>,
    pub top_processes: Vec<(String, f64, f64)>,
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

/// Computes listening totals and top artists from `kind = 'listen'` events,
/// reusing precomputed `nights` and filtering `likely_asleep` tracks when `include_sleep_listens == false`.
pub async fn get_music_summary_opts(
    pool: &SqlitePool,
    nights: &[crate::sleep::InferredSleepNight],
    include_sleep_listens: bool,
) -> Result<MusicSummary, sqlx::Error> {
    let since_24h_ms = devices::now_utc_ms().saturating_sub(86_400 * 1000);
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT start_utc_ms, metadata FROM events WHERE kind = 'listen' ORDER BY start_utc_ms ASC;",
    )
    .fetch_all(pool)
    .await?;

    let mut total_listens = 0i64;
    let mut listens_last_24h = 0i64;
    let mut likely_asleep_excluded = 0i64;
    let mut artist_counts: HashMap<String, i64> = HashMap::new();

    for (ts, meta_str) in rows {
        let is_asleep = crate::sleep::is_likely_asleep_timestamp(ts, nights);
        if is_asleep && !include_sleep_listens {
            likely_asleep_excluded += 1;
            continue;
        }
        total_listens += 1;
        if ts >= since_24h_ms {
            listens_last_24h += 1;
        }
        if let Some(artist) = serde_json::from_str::<Value>(&meta_str)
            .ok()
            .and_then(|v| v.get("artist_name").and_then(Value::as_str).map(str::to_owned))
        {
            *artist_counts.entry(artist).or_insert(0) += 1;
        }
    }

    let mut top_artists: Vec<ArtistCount> = artist_counts
        .into_iter()
        .map(|(artist_name, listen_count)| ArtistCount {
            artist_name,
            listen_count,
        })
        .collect();
    top_artists.sort_by(|a, b| {
        b.listen_count
            .cmp(&a.listen_count)
            .then_with(|| a.artist_name.cmp(&b.artist_name))
    });
    top_artists.truncate(5);

    Ok(MusicSummary {
        total_listens,
        listens_last_24h,
        likely_asleep_excluded,
        include_sleep_listens,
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

#[derive(Debug, FromRow)]
struct DayEventRow {
    kind: String,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
    value: Option<f64>,
    metadata: String,
}

fn day_local_date(utc_ms: i64, offset: UtcOffset) -> Option<Date> {
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(utc_ms) * 1_000_000).ok()?;
    Some(dt.to_offset(offset).date())
}

fn merge_swimlane_blocks(mut blocks: Vec<SwimlaneBlock>, max_gap_ms: i64) -> Vec<SwimlaneBlock> {
    blocks.sort_by_key(|b| (b.start_utc_ms, b.end_utc_ms));
    let mut merged: Vec<SwimlaneBlock> = Vec::with_capacity(blocks.len());
    for block in blocks {
        if block.end_utc_ms <= block.start_utc_ms {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.category == block.category
            && last.label == block.label
            && block.start_utc_ms <= last.end_utc_ms.saturating_add(max_gap_ms)
        {
            last.end_utc_ms = last.end_utc_ms.max(block.end_utc_ms);
            continue;
        }
        merged.push(block);
    }
    merged
}

/// Computes day-scoped dashboard metrics, 7-day Oura-style trend series, 24h cross-device swimlane blocks,
/// and system health sparklines for a selected `YYYY-MM-DD` local day (defaulting to today).
/// Option-aware day insights allowing dashboard callers to toggle `likely_asleep` listen inclusion.
pub async fn get_day_insights_opts(
    pool: &SqlitePool,
    requested_day: Option<&str>,
    include_sleep_listens: bool,
) -> Result<DayInsights, sqlx::Error> {
    let now_ms = devices::now_utc_ms();

    let tz_row: Option<(i32,)> =
        sqlx::query_as("SELECT tz_offset_secs FROM events ORDER BY start_utc_ms DESC LIMIT 1;")
            .fetch_optional(pool)
            .await?;
    let tz_offset_secs = tz_row.map(|(t,)| t).unwrap_or(19_800);
    let offset = UtcOffset::from_whole_seconds(tz_offset_secs).unwrap_or(UtcOffset::UTC);
    let today_date = day_local_date(now_ms, offset).unwrap_or(Date::MIN);

    let day_fmt = format_description::parse_borrowed::<2>("[year]-[month]-[day]")
        .expect("static date format");
    let short_fmt = format_description::parse_borrowed::<2>("[month]/[day]")
        .expect("static short format");

    let target_date = requested_day
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| Date::parse(s, &day_fmt).ok())
        .unwrap_or(today_date);

    let is_today = target_date == today_date;
    let prev_date = target_date.previous_day().unwrap_or(target_date);
    let next_date = target_date.next_day().unwrap_or(target_date);

    let midnight_local = target_date.midnight().assume_offset(offset);
    let day_start_utc_ms = (midnight_local.unix_timestamp_nanos() / 1_000_000) as i64;
    let day_end_utc_ms = day_start_utc_ms + 86_400_000;
    let trend_start_utc_ms = day_start_utc_ms - 6 * 86_400_000;

    let rows = sqlx::query_as::<_, DayEventRow>(
        "SELECT kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata
         FROM events
         WHERE kind IN ('app_focus', 'screen_session', 'steps', 'notification_summary', 'listen')
           AND start_utc_ms >= ? AND start_utc_ms < ?
           AND end_utc_ms >= ?
         ORDER BY start_utc_ms ASC, id ASC;",
    )
    .bind(trend_start_utc_ms - 86_400_000)
    .bind(day_end_utc_ms)
    .bind(trend_start_utc_ms)
    .fetch_all(pool)
    .await?;

    let mut focus_ms_by_day: HashMap<Date, i64> = HashMap::new();
    let mut phone_ms_by_day: HashMap<Date, i64> = HashMap::new();
    let mut steps_by_day: HashMap<Date, f64> = HashMap::new();

    let mut laptop_focus_ms = 0i64;
    let mut laptop_input_secs = 0i64;
    let mut laptop_cat_ms: HashMap<&'static str, i64> = HashMap::new();
    let mut laptop_app_ms: HashMap<(String, &'static str), i64> = HashMap::new();

    let mut phone_screen_ms = 0i64;
    let mut phone_app_ms: HashMap<(String, String), i64> = HashMap::new();
    let mut phone_notifications = 0i64;
    let mut phone_notif_map: HashMap<String, i64> = HashMap::new();

    let mut steps_day_f = 0.0f64;
    let mut steps_origin: Option<String> = None;

    let mut raw_day_listens: Vec<(i64, String, String)> = Vec::new();

    let mut laptop_blocks: Vec<SwimlaneBlock> = Vec::new();
    let mut phone_blocks: Vec<SwimlaneBlock> = Vec::new();
    let mut calendar_blocks: Vec<SwimlaneBlock> = Vec::new();
    let mut browser_domain_ms: HashMap<(String, &'static str), i64> = HashMap::new();
    let mut health_summary: Option<HealthSummaryView> = None;
    let mut code_activity: Option<CodeActivityView> = None;

    for row in rows {
        let ev_off = UtcOffset::from_whole_seconds(row.tz_offset_secs).unwrap_or(offset);
        let ev_date = day_local_date(row.start_utc_ms, ev_off);
        let meta = serde_json::from_str::<Value>(&row.metadata).ok();

        match row.kind.as_str() {
            "app_focus" => {
                let dur = row.end_utc_ms.saturating_sub(row.start_utc_ms);
                if let Some(d) = ev_date {
                    *focus_ms_by_day.entry(d).or_insert(0) += dur;
                }
                let clipped_s = row.start_utc_ms.max(day_start_utc_ms);
                let clipped_e = row.end_utc_ms.min(day_end_utc_ms);
                if clipped_e > clipped_s {
                    let cdur = clipped_e - clipped_s;
                    laptop_focus_ms += cdur;
                    let app = meta
                        .as_ref()
                        .and_then(|v| v.get("app").and_then(Value::as_str))
                        .unwrap_or("app")
                        .to_owned();
                    let cat = classify_laptop_app(&app);
                    *laptop_cat_ms.entry(cat).or_insert(0) += cdur;
                    *laptop_app_ms.entry((app.clone(), cat)).or_insert(0) += cdur;
                    if let Some(domain) = meta
                        .as_ref()
                        .and_then(|v| v.get("domain").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let dcat = classify_browser_domain(domain);
                        *browser_domain_ms.entry((domain.to_owned(), dcat)).or_insert(0) += cdur;
                    }
                    if let Some(inp) = meta
                        .as_ref()
                        .and_then(|v| v.get("input_active_secs").and_then(Value::as_i64))
                    {
                        laptop_input_secs += inp;
                    }
                    laptop_blocks.push(SwimlaneBlock {
                        lane: SwimLane::Laptop,
                        start_utc_ms: clipped_s,
                        end_utc_ms: clipped_e,
                        category: cat.to_owned(),
                        label: app,
                    });
                }
            }
            "screen_session" => {
                let dur = row.end_utc_ms.saturating_sub(row.start_utc_ms);
                if let Some(d) = ev_date {
                    *phone_ms_by_day.entry(d).or_insert(0) += dur;
                }
                let clipped_s = row.start_utc_ms.max(day_start_utc_ms);
                let clipped_e = row.end_utc_ms.min(day_end_utc_ms);
                if clipped_e > clipped_s {
                    let cdur = clipped_e - clipped_s;
                    phone_screen_ms += cdur;
                    let app = meta
                        .as_ref()
                        .and_then(|v| v.get("app").and_then(Value::as_str))
                        .or_else(|| meta.as_ref().and_then(|v| v.get("package").and_then(Value::as_str)))
                        .unwrap_or("phone app")
                        .to_owned();
                    let cat = meta
                        .as_ref()
                        .and_then(|v| v.get("category").and_then(Value::as_str))
                        .unwrap_or("app")
                        .to_owned();
                    *phone_app_ms.entry((app.clone(), cat.clone())).or_insert(0) += cdur;
                    phone_blocks.push(SwimlaneBlock {
                        lane: SwimLane::Phone,
                        start_utc_ms: clipped_s,
                        end_utc_ms: clipped_e,
                        category: cat,
                        label: app,
                    });
                }
            }
            "steps" => {
                let val = row.value.unwrap_or(0.0).max(0.0);
                if let Some(d) = ev_date {
                    *steps_by_day.entry(d).or_insert(0.0) += val;
                    if d == target_date {
                        steps_day_f += val;
                        if let Some(orig) = meta
                            .as_ref()
                            .and_then(|v| v.get("origin_package").and_then(Value::as_str))
                        {
                            steps_origin = Some(orig.to_owned());
                        }
                    }
                }
            }
            "notification_summary" => {
                if row.start_utc_ms >= day_start_utc_ms && row.start_utc_ms < day_end_utc_ms {
                    let cnt = row.value.unwrap_or(0.0).max(0.0) as i64;
                    phone_notifications += cnt;
                    let name = meta
                        .as_ref()
                        .and_then(|v| v.get("app").and_then(Value::as_str))
                        .or_else(|| meta.as_ref().and_then(|v| v.get("package").and_then(Value::as_str)))
                        .unwrap_or("Other")
                        .to_owned();
                    *phone_notif_map.entry(name).or_insert(0) += cnt;
                }
            }
            "listen" => {
                if row.start_utc_ms >= day_start_utc_ms && row.start_utc_ms < day_end_utc_ms {
                    let track = meta
                        .as_ref()
                        .and_then(|v| v.get("track_name").and_then(Value::as_str))
                        .unwrap_or("Unknown")
                        .to_owned();
                    let artist = meta
                        .as_ref()
                        .and_then(|v| v.get("artist_name").and_then(Value::as_str))
                        .unwrap_or("Unknown")
                        .to_owned();
                    raw_day_listens.push((row.start_utc_ms, track, artist));
                }
            }
            "calendar_block" => {
                let clipped_s = row.start_utc_ms.max(day_start_utc_ms);
                let clipped_e = row.end_utc_ms.min(day_end_utc_ms);
                if clipped_e > clipped_s {
                    let title = meta
                        .as_ref()
                        .and_then(|v| v.get("title").and_then(Value::as_str))
                        .unwrap_or("Busy")
                        .to_owned();
                    calendar_blocks.push(SwimlaneBlock {
                        lane: SwimLane::Calendar,
                        start_utc_ms: clipped_s,
                        end_utc_ms: clipped_e,
                        category: "Calendar".to_owned(),
                        label: title,
                    });
                }
            }
            "health_summary" => {
                if row.start_utc_ms < day_end_utc_ms
                    && row.end_utc_ms > day_start_utc_ms
                    && let Some(m) = meta.as_ref()
                {
                    health_summary = Some(HealthSummaryView {
                        distance_m: m.get("distance_m").and_then(Value::as_f64),
                        active_kcal: m.get("active_kcal").and_then(Value::as_f64),
                        exercise_mins: m.get("exercise_mins").and_then(Value::as_i64),
                        exercise_type: m
                            .get("exercise_type")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        hc_sleep_mins: m.get("hc_sleep_mins").and_then(Value::as_i64),
                    });
                }
            }
            "code_activity" => {
                if row.start_utc_ms < day_end_utc_ms
                    && row.end_utc_ms > day_start_utc_ms
                    && let Some(m) = meta.as_ref()
                {
                    code_activity = Some(CodeActivityView {
                        commits: m.get("commits").and_then(Value::as_i64).unwrap_or(0),
                        prs_opened: m.get("prs_opened").and_then(Value::as_i64).unwrap_or(0),
                        prs_merged: m.get("prs_merged").and_then(Value::as_i64).unwrap_or(0),
                        repos_count: m.get("repos_count").and_then(Value::as_i64).unwrap_or(0),
                    });
                }
            }
            _ => {}
        }
    }

    // Pull inferred sleep windows across the 10-day window so both today's night and 7-day trend populate cleanly.
    let sleep_res = crate::sleep::compute_inferred_sleep(pool, 10).await?;
    let mut music_listens_day = 0i64;
    let mut music_likely_asleep_day = 0i64;
    let mut music_recent_tracks: Vec<(String, String)> = Vec::new();
    let mut listen_marks: Vec<(i64, String)> = Vec::new();
    for (ts, track, artist) in raw_day_listens {
        let is_asleep = crate::sleep::is_likely_asleep_timestamp(ts, &sleep_res.nights);
        if is_asleep {
            music_likely_asleep_day += 1;
        }
        if !is_asleep || include_sleep_listens {
            music_listens_day += 1;
            listen_marks.push((ts, format!("{track} — {artist}")));
            music_recent_tracks.push((track, artist));
        }
    }
    music_recent_tracks.reverse();
    music_recent_tracks.truncate(5);
    let mut sleep_secs_by_day: HashMap<String, i64> = HashMap::new();
    let mut sleep_window: Option<(i64, i64, bool, String)> = None;
    let mut rest_blocks: Vec<SwimlaneBlock> = Vec::new();
    let target_day_str = target_date.format(&day_fmt).unwrap_or_default();

    for night in &sleep_res.nights {
        *sleep_secs_by_day
            .entry(night.wake_day.clone())
            .or_insert(0) += night.duration_secs;
        if night.wake_day == target_day_str && sleep_window.is_none() {
            sleep_window = Some((
                night.sleep_start_utc_ms,
                night.wake_utc_ms,
                night.charging_during,
                night.confidence.clone(),
            ));
        }
        let s = night.sleep_start_utc_ms.max(day_start_utc_ms);
        let e = night.wake_utc_ms.min(day_end_utc_ms);
        if e > s {
            rest_blocks.push(SwimlaneBlock {
                lane: SwimLane::Rest,
                start_utc_ms: s,
                end_utc_ms: e,
                category: "Sleep".to_owned(),
                label: "Inferred sleep".to_owned(),
            });
        }
    }

    // Add laptop sleep/suspend blocks on Rest lane if not already covered by inferred sleep.
    let rest_rows = sqlx::query_as::<_, DayEventRow>(
        "SELECT kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata
         FROM events
         WHERE start_utc_ms >= ? AND start_utc_ms < ?
           AND kind = 'device_lifecycle'
         ORDER BY start_utc_ms ASC, id ASC;",
    )
    .bind(day_start_utc_ms - 86_400_000)
    .bind(day_end_utc_ms)
    .fetch_all(pool)
    .await?;
    let mut suspend_start: Option<i64> = None;
    for r in rest_rows {
        let state = serde_json::from_str::<Value>(&r.metadata)
            .ok()
            .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_owned));
        match state.as_deref() {
            Some("suspend" | "shutdown") => {
                if suspend_start.is_none() {
                    suspend_start = Some(r.start_utc_ms);
                }
            }
            Some("resume" | "boot") => {
                if let Some(ss) = suspend_start.take() {
                    let s = ss.max(day_start_utc_ms);
                    let e = r.start_utc_ms.min(day_end_utc_ms);
                    if e > s {
                        rest_blocks.push(SwimlaneBlock {
                            lane: SwimLane::Rest,
                            start_utc_ms: s,
                            end_utc_ms: e,
                            category: "Standby".to_owned(),
                            label: "Device suspend/off".to_owned(),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // Build sorted breakdowns and 7-day trend vector (oldest -> newest).
    let mut laptop_categories: Vec<CategoryBreakdown> = laptop_cat_ms
        .into_iter()
        .filter(|(_, ms)| *ms >= 1000)
        .map(|(category, ms)| CategoryBreakdown {
            category: category.to_owned(),
            duration_secs: ms / 1000,
        })
        .collect();
    laptop_categories.sort_by(|a, b| b.duration_secs.cmp(&a.duration_secs));

    let mut laptop_top_apps: Vec<AppDuration> = laptop_app_ms
        .into_iter()
        .filter(|(_, ms)| *ms >= 1000)
        .map(|((name, cat), ms)| AppDuration {
            name,
            category: cat.to_owned(),
            duration_secs: ms / 1000,
        })
        .collect();
    laptop_top_apps.sort_by(|a, b| b.duration_secs.cmp(&a.duration_secs));
    laptop_top_apps.truncate(8);

    let mut phone_top_apps: Vec<AppDuration> = phone_app_ms
        .into_iter()
        .filter(|(_, ms)| *ms >= 1000)
        .map(|((name, category), ms)| AppDuration {
            name,
            category,
            duration_secs: ms / 1000,
        })
        .collect();
    phone_top_apps.sort_by(|a, b| b.duration_secs.cmp(&a.duration_secs));
    phone_top_apps.truncate(8);

    let mut phone_notif_apps: Vec<(String, i64)> = phone_notif_map
        .into_iter()
        .filter(|(_, c)| *c > 0)
        .collect();
    phone_notif_apps.sort_by(|a, b| b.1.cmp(&a.1));
    phone_notif_apps.truncate(5);

    let mut trends_7d = Vec::with_capacity(7);
    for back in (0..7).rev() {
        let d = target_date - Duration::days(back);
        let d_str = d.format(&day_fmt).unwrap_or_default();
        let short = d.format(&short_fmt).unwrap_or_else(|_| d_str.clone());
        trends_7d.push(DayTrendPoint {
            day: d_str.clone(),
            short_label: short,
            laptop_focus_secs: focus_ms_by_day.get(&d).copied().unwrap_or(0) / 1000,
            phone_screen_secs: phone_ms_by_day.get(&d).copied().unwrap_or(0) / 1000,
            sleep_secs: sleep_secs_by_day.get(&d_str).copied().unwrap_or(0),
            steps: steps_by_day.get(&d).copied().unwrap_or(0.0).round() as i64,
        });
    }

    // Selected-day system_sample series for Health CPU sparkline & latest hardware telemetry.
    let sys_rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT start_utc_ms, metadata
         FROM events
         WHERE kind = 'system_sample'
           AND start_utc_ms >= ? AND start_utc_ms < ?
         ORDER BY start_utc_ms ASC;",
    )
    .bind(day_start_utc_ms)
    .bind(day_end_utc_ms)
    .fetch_all(pool)
    .await?;

    let mut cpu_buckets: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
    let mut gpu_buckets: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
    let bucket_ms = 30 * 60_000i64;
    let mut ram_latest_mb: Option<(f64, f64)> = None;
    let mut temp_latest_c: Option<f64> = None;
    let mut gpu_latest: Option<(f64, Option<f64>)> = None;
    let mut laptop_docked: Option<bool> = None;
    let mut slowdown_culprits: Vec<SlowdownCulprit> = Vec::new();
    let mut agent_cpu_latest_pct: Option<f64> = None;
    let mut agent_ram_latest_mb: Option<f64> = None;
    let mut top_processes: Vec<(String, f64, f64)> = Vec::new();

    for (ts, meta_str) in sys_rows {
        if let Ok(meta) = serde_json::from_str::<Value>(&meta_str) {
            if let Some(cpu) = meta.get("cpu_pct").and_then(Value::as_f64) {
                let b = (ts.saturating_sub(day_start_utc_ms)) / bucket_ms;
                cpu_buckets.entry(b).or_default().push(cpu);
            }
            if let Some(gpu) = meta.get("gpu_pct").and_then(Value::as_f64) {
                let b = (ts.saturating_sub(day_start_utc_ms)) / bucket_ms;
                gpu_buckets.entry(b).or_default().push(gpu);
                let gtemp = meta.get("gpu_temp_c").and_then(Value::as_f64);
                gpu_latest = Some((gpu, gtemp));
            }
            if let Some(docked) = meta.get("docked").and_then(Value::as_bool) {
                laptop_docked = Some(docked);
            }
            if let (Some(u), Some(tot)) = (
                meta.get("ram_used_mb").and_then(Value::as_f64),
                meta.get("ram_total_mb").and_then(Value::as_f64),
            ) {
                ram_latest_mb = Some((u, tot));
            }
            if let Some(t) = meta.get("temp_c").and_then(Value::as_f64) {
                temp_latest_c = Some(t);
            }
            agent_cpu_latest_pct = meta.get("agent_cpu_pct").and_then(Value::as_f64).or(agent_cpu_latest_pct);
            agent_ram_latest_mb = meta.get("agent_ram_mb").and_then(Value::as_f64).or(agent_ram_latest_mb);
            if let Some(arr) = meta.get("top_processes").and_then(Value::as_array) {
                let mut by_exe: HashMap<String, (String, f64, f64)> = HashMap::new();
                for p in arr {
                    if let Some(name) = p.get("name").and_then(Value::as_str) {
                        let c = p.get("cpu_pct").and_then(Value::as_f64).unwrap_or(0.0);
                        let m = p.get("ram_mb").and_then(Value::as_f64).unwrap_or(0.0);
                        let key = name.to_ascii_lowercase();
                        let entry = by_exe.entry(key).or_insert_with(|| (name.to_owned(), 0.0, 0.0));
                        entry.1 += c;
                        entry.2 += m;
                    }
                }
                let mut grouped: Vec<(String, f64, f64)> = by_exe.into_values().collect();
                grouped.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
                });
                grouped.truncate(5);
                top_processes = grouped;
            }
            if meta.get("slowdown").and_then(Value::as_bool) == Some(true) {
                let reason = meta
                    .get("slowdown_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("load")
                    .to_owned();
                let cpu_pct = meta.get("cpu_pct").and_then(Value::as_f64).unwrap_or(0.0);
                let gpu_pct = meta.get("gpu_pct").and_then(Value::as_f64);
                let top_proc = top_processes.first().map(|p| p.0.clone());
                slowdown_culprits.push(SlowdownCulprit {
                    utc_ms: ts,
                    reason,
                    cpu_pct,
                    gpu_pct,
                    top_proc,
                });
            }
        }
    }
    slowdown_culprits.reverse();
    slowdown_culprits.truncate(10);
    let cpu_sparkline: Vec<f64> = cpu_buckets
        .into_values()
        .map(|vals| vals.iter().sum::<f64>() / vals.len().max(1) as f64)
        .collect();
    let gpu_sparkline: Vec<f64> = gpu_buckets
        .into_values()
        .map(|vals| vals.iter().sum::<f64>() / vals.len().max(1) as f64)
        .collect();

    let mut browser_domains: Vec<AppDuration> = browser_domain_ms
        .into_iter()
        .map(|((name, category), ms)| AppDuration {
            name,
            category: category.to_owned(),
            duration_secs: ms / 1000,
        })
        .collect();
    browser_domains.sort_by(|a, b| b.duration_secs.cmp(&a.duration_secs));
    browser_domains.truncate(8);

    let mut swimlane = Vec::new();
    swimlane.extend(merge_swimlane_blocks(rest_blocks, 60_000));
    swimlane.extend(merge_swimlane_blocks(laptop_blocks, 30_000));
    swimlane.extend(merge_swimlane_blocks(phone_blocks, 30_000));
    swimlane.extend(merge_swimlane_blocks(calendar_blocks, 0));

    let sleep_secs = *sleep_secs_by_day.get(&target_day_str).unwrap_or(&0);

    Ok(DayInsights {
        day: target_day_str,
        prev_day: prev_date.format(&day_fmt).unwrap_or_default(),
        next_day: next_date.format(&day_fmt).unwrap_or_default(),
        is_today,
        tz_offset_secs,
        day_start_utc_ms,
        day_end_utc_ms,
        now_utc_ms: now_ms,
        laptop_focus_secs: laptop_focus_ms / 1000,
        laptop_input_secs,
        laptop_categories,
        laptop_top_apps,
        phone_screen_secs: phone_screen_ms / 1000,
        phone_notifications,
        phone_top_apps,
        phone_notif_apps,
        steps_day: steps_day_f.round() as i64,
        steps_origin,
        sleep_secs,
        sleep_window,
        sleep_summary: sleep_res,
        music_listens_day,
        music_likely_asleep_day,
        music_recent_tracks,
        trends_7d,
        swimlane,
        listen_marks,
        cpu_sparkline,
        gpu_sparkline,
        gpu_latest,
        laptop_docked,
        slowdown_culprits,
        browser_domains,
        health_summary,
        code_activity,
        ram_latest_mb,
        temp_latest_c,
        agent_cpu_latest_pct,
        agent_ram_latest_mb,
        top_processes,
    })
}

/// Aggregates today's laptop app categories + latest laptop/phone power, audio, and ping metrics.
pub async fn get_hub_rich_overview(pool: &SqlitePool) -> Result<HubRichOverview, sqlx::Error> {
    let now_ms = devices::now_utc_ms();
    let recent_floor_ms = now_ms.saturating_sub(2 * 86_400_000);

    let focus_rows = sqlx::query_as::<_, LaptopFocusRow>(
        "SELECT start_utc_ms, end_utc_ms, metadata
         FROM events
         WHERE kind = 'app_focus'
           AND start_utc_ms >= ?
           AND date((start_utc_ms / 1000) + tz_offset_secs, 'unixepoch')
             = date((? / 1000) + tz_offset_secs, 'unixepoch');",
    )
    .bind(recent_floor_ms)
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
           AND start_utc_ms >= ?
           AND date((start_utc_ms / 1000) + tz_offset_secs, 'unixepoch')
             = date((? / 1000) + tz_offset_secs, 'unixepoch');",
    )
    .bind(recent_floor_ms)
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

    #[tokio::test]
    async fn day_insights_builds_7d_trends_top_apps_and_swimlane() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_day_insights_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = crate::db::open_pool(&path).await.unwrap();
        let now_ms = devices::now_utc_ms();

        sqlx::query(
            "INSERT INTO raw_events (id, source, external_id, received_at_utc_ms, payload)
             VALUES ('ri1', 'laptop', 'ext-1', ?, '{}'),
                    ('ri2', 'phone', 'ext-2', ?, '{}'),
                    ('ri3', 'phone', 'ext-3', ?, '{}');",
        )
        .bind(now_ms)
        .bind(now_ms)
        .bind(now_ms)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO events (id, raw_event_id, source, kind, external_id, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms)
             VALUES ('ei1', 'ri1', 'laptop', 'app_focus', 'ext-1', ?, ?, 19800, 1800.0, '{\"app\":\"Code.exe\",\"input_active_secs\":1200}', ?),
                    ('ei2', 'ri2', 'phone', 'screen_session', 'ext-2', ?, ?, 19800, 600.0, '{\"package\":\"com.reddit.frontpage\",\"app\":\"Reddit\",\"category\":\"social\"}', ?),
                    ('ei3', 'ri3', 'phone', 'steps', 'ext-3', ?, ?, 19800, 2400.0, '{\"origin_package\":\"com.sec.android.app.shealth\",\"granularity\":\"daily\"}', ?);",
        )
        .bind(now_ms - 1_800_000)
        .bind(now_ms)
        .bind(now_ms)
        .bind(now_ms - 600_000)
        .bind(now_ms)
        .bind(now_ms)
        .bind(now_ms - 600_000)
        .bind(now_ms)
        .bind(now_ms)
        .execute(&pool)
        .await
        .unwrap();

        let insights = get_day_insights_opts(&pool, None, false).await.unwrap();
        assert_eq!(insights.trends_7d.len(), 7);
        assert!(insights.laptop_focus_secs >= 1799);
        assert!(insights.phone_screen_secs >= 599);
        assert_eq!(insights.steps_day, 2400);
        assert_eq!(insights.laptop_top_apps[0].name, "Code.exe");
        assert_eq!(insights.phone_top_apps[0].name, "Reddit");
        assert!(insights.swimlane.iter().any(|b| b.lane == SwimLane::Laptop));
        assert!(insights.swimlane.iter().any(|b| b.lane == SwimLane::Phone));

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
