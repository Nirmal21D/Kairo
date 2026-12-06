use axum::{
    Form,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use maud::{DOCTYPE, Markup, html};
use serde::Deserialize;
use serde_json::Value;
use sqlx::SqlitePool;
use telemetry_core::PROJECT_NAME;
use time::{OffsetDateTime, UtcOffset, format_description};

use crate::{
    doomscroll::{self, DoomscrollConfig, DoomscrollQuery, DoomscrollSession},
    queries::{
        self, ConnectorView, CoverageQuery, CoverageView, EventQuery, GapKind, MergedEvent,
        MusicSummary, TimelineItem,
    },
};

/// Vendored pre-built htmx 2.0.4 embedded in the server binary (no CDN).
const HTMX_JS: &str = include_str!("../assets/htmx.min.js");

const BASE_CSS: &str = r#"
:root { color-scheme: dark light; font-family: system-ui, -apple-system, sans-serif; }
body { margin: 0 auto; max-width: 880px; padding: 1rem; line-height: 1.45; }
header { margin-bottom: 1rem; border-bottom: 1px solid #8884; padding-bottom: 0.75rem; }
h1 { margin: 0 0 0.25rem 0; font-size: 1.35rem; }
.subtitle { margin: 0; opacity: 0.75; font-size: 0.9rem; }
.summary-box { border: 1px solid #8884; border-radius: 6px; padding: 0.7rem 0.85rem; margin: 0.85rem 0; font-size: 0.9rem; }
.summary-title { font-weight: 600; margin-bottom: 0.25rem; }
form.filters { display: flex; flex-wrap: wrap; gap: 0.6rem; align-items: end; margin: 1rem 0; }
label { display: flex; flex-direction: column; font-size: 0.82rem; gap: 0.25rem; }
select, button { padding: 0.4rem 0.6rem; font-size: 0.9rem; }
.meta-bar { font-size: 0.85rem; opacity: 0.75; margin-bottom: 0.75rem; }
.event-list { display: flex; flex-direction: column; gap: 0.65rem; }
.event-card { border: 1px solid #8884; border-radius: 6px; padding: 0.7rem 0.85rem; }
.gap-card { border: 1px dashed #8886; border-radius: 6px; padding: 0.55rem 0.85rem; font-size: 0.88rem; opacity: 0.9; }
.gap-unexplained { border-color: #d97706; }
.event-top { display: flex; flex-wrap: wrap; justify-content: space-between; gap: 0.4rem; font-weight: 600; }
.event-sub { font-size: 0.84rem; opacity: 0.8; margin-top: 0.25rem; }
.badge { display: inline-block; padding: 0.1rem 0.45rem; border-radius: 4px; font-size: 0.75rem; border: 1px solid #8885; margin-left: 0.35rem; }
.badge-warn { border-color: #d97706; color: #f59e0b; }
pre.json { margin: 0.45rem 0 0 0; padding: 0.45rem; background: #8881; border-radius: 4px; font-size: 0.8rem; overflow-x: auto; }
.empty { padding: 1.5rem; border: 1px dashed #8885; border-radius: 6px; text-align: center; opacity: 0.8; }
"#;

/// `GET /static/htmx.min.js` — serves the locally vendored htmx bundle from binary memory.
pub async fn htmx_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        HTMX_JS,
    )
}

/// `GET /` — bare server-rendered timeline page using Maud and htmx.
pub async fn index(
    State(pool): State<SqlitePool>,
    Query(filter): Query<EventQuery>,
) -> Result<Html<String>, Response> {
    let events = queries::list_events(&pool, &filter)
        .await
        .map_err(internal_err)?;
    let sources = queries::list_distinct_sources(&pool)
        .await
        .map_err(internal_err)?;
    let devices = queries::list_device_views(&pool)
        .await
        .map_err(internal_err)?;
    let music_summary = queries::get_music_summary(&pool)
        .await
        .map_err(internal_err)?;
    let connectors = queries::list_connectors(&pool)
        .await
        .map_err(internal_err)?;
    let coverage = queries::list_coverage(&pool, &CoverageQuery { limit: Some(7), ..Default::default() })
        .await
        .map_err(internal_err)?;
    let (doom_cfg, doom_sessions) =
        doomscroll::detect_doomscroll_sessions(&pool, &DoomscrollQuery::default())
            .await
            .map_err(internal_err)?;
    let timeline_items = queries::build_timeline_items(&events);

    let selected_source = filter.clean_source().unwrap_or("");
    let selected_device = filter.clean_device().unwrap_or("");
    let selected_limit = filter.clamped_limit();

    let page = html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (PROJECT_NAME) " — Timeline" }
                style { (maud::PreEscaped(BASE_CSS)) }
                script src="/static/htmx.min.js" {}
            }
            body {
                header {
                    h1 { (PROJECT_NAME) }
                    p class="subtitle" {
                        "Timeline · "
                        a href="/v1/events" { "/v1/events" }
                        " · "
                        a href="/v1/devices" { "/v1/devices" }
                        " · "
                        a href="/v1/coverage" { "/v1/coverage" }
                        " · "
                        a href="/v1/connectors" { "/v1/connectors" }
                        " · "
                        a href="/v1/doomscroll" { "/v1/doomscroll" }
                    }
                }

                (render_music_summary(&music_summary, &connectors))
                (render_doomscroll_summary(&doom_cfg, &doom_sessions))
                (render_coverage_summary(&coverage))

                form class="filters"
                    hx-get="/partials/events"
                    hx-target="#events-list"
                    hx-trigger="change, submit"
                {
                    label {
                        "Source"
                        select name="source" {
                            option value="" selected[selected_source.is_empty()] { "All sources" }
                            @for src in &sources {
                                option value=(src) selected[selected_source == src] { (src) }
                            }
                        }
                    }

                    label {
                        "Device"
                        select name="device" {
                            option value="" selected[selected_device.is_empty()] { "All devices" }
                            @for dev in &devices {
                                option value=(dev.name) selected[selected_device == dev.name || selected_device == dev.id] {
                                    (dev.name) " (" (dev.kind) ")"
                                }
                            }
                        }
                    }

                    label {
                        "Limit"
                        select name="limit" {
                            @for opt in [50_i64, 100, 200] {
                                option value=(opt) selected[selected_limit == opt] { (opt) }
                            }
                        }
                    }

                    button type="submit" { "Refresh" }
                }

                div id="events-list" {
                    (render_timeline_list(&timeline_items, events.len()))
                }
            }
        }
    };

    Ok(Html(page.into_string()))
}

/// `GET /partials/events` — htmx fragment returning just the filtered timeline list.
pub async fn events_partial(
    State(pool): State<SqlitePool>,
    Query(filter): Query<EventQuery>,
) -> Result<Html<String>, Response> {
    let events = queries::list_events(&pool, &filter)
        .await
        .map_err(internal_err)?;
    let timeline_items = queries::build_timeline_items(&events);
    Ok(Html(render_timeline_list(&timeline_items, events.len()).into_string()))
}

#[derive(Debug, Deserialize)]
pub struct DoomscrollSettingsForm {
    pub packages: String,
    pub threshold_mins: i64,
}

/// `POST /settings/doomscroll` — saves feed package list and threshold directly into SQLite (no JS, no restart).
pub async fn update_doomscroll_settings(
    State(pool): State<SqlitePool>,
    Form(form): Form<DoomscrollSettingsForm>,
) -> Result<Redirect, Response> {
    doomscroll::save_config(&pool, Some(&form.packages), Some(form.threshold_mins))
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid doomscroll settings: {e}")).into_response())?;
    Ok(Redirect::to("/"))
}

fn render_doomscroll_summary(cfg: &DoomscrollConfig, sessions: &[DoomscrollSession]) -> Markup {
    let pkg_csv = cfg.packages.join(", ");
    html! {
        section class="summary-box" {
            div class="summary-title" {
                "Doomscroll (>= " (cfg.threshold_mins) "m · " (sessions.len()) " session(s))"
            }
            @for s in sessions.iter().take(5) {
                div {
                    (format_local_time(s.start_utc_ms, s.tz_offset_secs))
                    " · " (s.device_name) ": "
                    (format_duration(s.active_duration_secs * 1000))
                    @if !s.packages.is_empty() {
                        " ("
                        @for (i, p) in s.packages.iter().take(3).enumerate() {
                            @if i > 0 { ", " }
                            (p.package) " " (format_duration(p.duration_secs * 1000))
                        }
                        ")"
                    }
                }
            }
            details style="margin-top:0.45rem;" {
                summary style="cursor:pointer;opacity:0.85;font-size:0.85rem;" {
                    "Edit feed packages & threshold (" (cfg.packages.len()) " packages, " (cfg.threshold_mins) "m)"
                }
                form method="post" action="/settings/doomscroll" style="margin-top:0.45rem;display:flex;flex-wrap:wrap;gap:0.5rem;align-items:flex-end;" {
                    label style="flex:1 1 320px;" {
                        "Feed packages (comma-separated)"
                        input type="text" name="packages" value=(pkg_csv) style="width:100%;box-sizing:border-box;" {}
                    }
                    label {
                        "Threshold (mins)"
                        input type="number" name="threshold_mins" min="1" max="720" value=(cfg.threshold_mins) style="width:5rem;" {}
                    }
                    button type="submit" { "Save" }
                }
                div style="margin-top:0.3rem;opacity:0.75;font-size:0.8rem;" {
                    "Optional (off by default): " (doomscroll::OPTIONAL_FEED_PACKAGES.join(", "))
                }
            }
        }
    }
}

fn render_coverage_summary(coverage: &[CoverageView]) -> Markup {
    if coverage.is_empty() {
        return html! {};
    }

    html! {
        section class="summary-box" {
            div class="summary-title" { "Device Coverage (Derived from Events)" }
            @for row in coverage {
                @let asleep_label = if row.device_kind == "phone" { " · standby/off " } else { " · device asleep/off " };
                div {
                    (row.day) " · " (row.device_name) ": "
                    "observed " (format_duration(row.observed_secs * 1000))
                    (asleep_label) (format_duration(row.asleep_secs * 1000))
                    " · paused " (format_duration(row.paused_secs * 1000))
                    @if row.device_kind != "phone" || row.agent_stopped_secs > 0 {
                        " · agent not running " (format_duration(row.agent_stopped_secs * 1000))
                    }
                    " · missing " (format_duration(row.missing_secs * 1000))
                    " (" (row.event_count) " events)"
                }
            }
        }
    }
}

fn render_timeline_list(items: &[TimelineItem], raw_count: usize) -> Markup {
    html! {
        div class="meta-bar" {
            "Showing " (items.len()) " timeline item(s) (from " (raw_count) " stored event(s)), newest first."
        }
        @if items.is_empty() {
            div class="empty" {
                "No events stored yet. Register a device and POST a batch to /v1/ingest."
            }
        } @else {
            div class="event-list" {
                @for item in items {
                    @match item {
                        TimelineItem::Event(merged) => (render_event_card(merged)),
                        TimelineItem::Gap { kind, device_name, start_utc_ms, end_utc_ms, tz_offset_secs } => {
                            (render_gap_card(*kind, device_name, *start_utc_ms, *end_utc_ms, *tz_offset_secs))
                        }
                    }
                }
            }
        }
    }
}

fn render_gap_card(
    kind: GapKind,
    device_name: &str,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
) -> Markup {
    let dur = format_duration(end_utc_ms.saturating_sub(start_utc_ms));
    let start_str = format_local_time(start_utc_ms, tz_offset_secs);
    let end_str = format_local_time(end_utc_ms, tz_offset_secs);
    let (class_name, title, badge) = match kind {
        GapKind::DeviceAsleepOrOff => (
            "gap-card",
            format!("Explained gap: {device_name} device asleep/off ({dur})"),
            "device asleep/off",
        ),
        GapKind::Paused => (
            "gap-card",
            format!("Explained gap: {device_name} paused ({dur})"),
            "paused",
        ),
        GapKind::AgentStopped => (
            "gap-card",
            format!("Explained gap: {device_name} agent not running ({dur})"),
            "agent not running",
        ),
        GapKind::Unexplained => (
            "gap-card gap-unexplained",
            format!("Unexplained gap: no events from {device_name} for {dur}"),
            "unexplained gap",
        ),
    };

    html! {
        div class=(class_name) {
            strong { (title) }
            span class="badge" { (badge) }
            div class="event-sub" { (start_str) " → " (end_str) }
        }
    }
}

fn render_music_summary(summary: &MusicSummary, connectors: &[ConnectorView]) -> Markup {
    let lb = connectors.iter().find(|c| c.connector == "listenbrainz");
    if summary.total_listens == 0 && lb.is_none() {
        return html! {};
    }

    html! {
        section class="summary-box" {
            div class="summary-title" {
                "Music (ListenBrainz) · "
                a href="/?source=listenbrainz" { "Show music timeline" }
                @if let Some(c) = lb {
                    span class="badge" {
                        @if c.backfill_done { "backfill done" } @else { "backfilling" }
                    }
                    @if let Some(err) = &c.last_error {
                        span class="badge badge-warn" { "error: " (err) }
                    }
                }
            }
            div {
                "Listens: " (summary.total_listens) " total · " (summary.listens_last_24h) " in last 24h"
                @if !summary.top_artists.is_empty() {
                    " · Top artists: "
                    @for (idx, a) in summary.top_artists.iter().enumerate() {
                        @if idx > 0 { ", " }
                        (a.artist_name) " (" (a.listen_count) ")"
                    }
                }
            }
        }
    }
}

fn render_event_card(merged: &MergedEvent) -> Markup {
    let ev = &merged.event;
    let local_time = format_local_time(merged.start_utc_ms, ev.tz_offset_secs);
    let duration_ms = merged.end_utc_ms.saturating_sub(merged.start_utc_ms);
    let has_skew = ev.clock_skew_flagged;
    let meta_pretty = serde_json::to_string_pretty(&ev.metadata).unwrap_or_else(|_| "{}".to_owned());
    let listen_label = if ev.kind == "listen" {
        let track = ev.metadata.get("track_name").and_then(Value::as_str);
        let artist = ev.metadata.get("artist_name").and_then(Value::as_str);
        match (track, artist) {
            (Some(t), Some(a)) => Some(format!("{t} — {a}")),
            _ => None,
        }
    } else {
        None
    };

    html! {
        article class="event-card" {
            div class="event-top" {
                span {
                    @if let Some(label) = &listen_label {
                        (label)
                        span class="badge" { (ev.source) }
                    } @else {
                        (ev.source) " · " (ev.kind)
                    }
                    @if let Some(dev_name) = &ev.device_name {
                        span class="badge" { (dev_name) }
                    }
                    @if merged.segment_count > 1 {
                        span class="badge" { (merged.segment_count) " merged chunks" }
                    }
                    @if has_skew {
                        span class="badge badge-warn" { "future_timestamp" }
                    }
                }
                span { (local_time) }
            }
            div class="event-sub" {
                "id=" (ev.id)
                @if let Some(seq) = ev.seq {
                    " · seq=" (seq)
                }
                @if let Some(epoch) = &ev.epoch {
                    " · epoch=" (epoch)
                }
                @if duration_ms > 0 {
                    " · duration=" (format_duration(duration_ms))
                }
                @if let Some(val) = ev.value {
                    " · value=" (val)
                }
            }
            @if ev.metadata != Value::Object(Default::default()) {
                pre class="json" { (meta_pretty) }
            }
        }
    }
}

pub(crate) fn format_local_time(utc_ms: i64, tz_offset_secs: i32) -> String {
    let Ok(utc_dt) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(utc_ms) * 1_000_000)
    else {
        return format!("{utc_ms}ms");
    };
    let offset = UtcOffset::from_whole_seconds(tz_offset_secs).unwrap_or(UtcOffset::UTC);
    let local_dt = utc_dt.to_offset(offset);
    let Ok(fmt) = format_description::parse_borrowed::<2>(
        "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory]:[offset_minute]",
    ) else {
        return local_dt.to_string();
    };
    local_dt.format(&fmt).unwrap_or_else(|_| local_dt.to_string())
}

pub(crate) fn format_duration(duration_ms: i64) -> String {
    if duration_ms < 1000 {
        format!("{duration_ms}ms")
    } else if duration_ms < 60_000 {
        format!("{:.1}s", duration_ms as f64 / 1000.0)
    } else {
        format!("{:.1}m", duration_ms as f64 / 60_000.0)
    }
}

fn internal_err(err: sqlx::Error) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("database query error: {err}"),
    )
        .into_response()
}
