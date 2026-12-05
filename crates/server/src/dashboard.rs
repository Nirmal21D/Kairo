use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use maud::{DOCTYPE, Markup, html};
use serde_json::Value;
use sqlx::SqlitePool;
use telemetry_core::PROJECT_NAME;
use time::{OffsetDateTime, UtcOffset, format_description};

use crate::queries::{self, ConnectorView, EventQuery, EventView, MusicSummary};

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
                    }
                }

                (render_music_summary(&music_summary, &connectors))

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
                    (render_events_list(&events))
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
    Ok(Html(render_events_list(&events).into_string()))
}

fn render_events_list(events: &[EventView]) -> Markup {
    html! {
        div class="meta-bar" {
            "Showing " (events.len()) " event(s), newest first."
        }
        @if events.is_empty() {
            div class="empty" {
                "No events stored yet. Register a device and POST a batch to /v1/ingest."
            }
        } @else {
            div class="event-list" {
                @for ev in events {
                    (render_event_card(ev))
                }
            }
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

fn render_event_card(ev: &EventView) -> Markup {
    let local_time = format_local_time(ev.start_utc_ms, ev.tz_offset_secs);
    let duration_ms = ev.end_utc_ms.saturating_sub(ev.start_utc_ms);
    let has_skew = has_future_flag(&ev.metadata);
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

fn has_future_flag(metadata: &Value) -> bool {
    metadata
        .get("_flags")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("future_timestamp")))
}

fn format_local_time(utc_ms: i64, tz_offset_secs: i32) -> String {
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

fn format_duration(duration_ms: i64) -> String {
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
