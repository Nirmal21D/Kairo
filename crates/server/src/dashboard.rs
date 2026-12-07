use axum::{
    Form,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use maud::{DOCTYPE, Markup, html};
use serde::Deserialize;
use serde_json::Value;
use sqlx::SqlitePool;
use telemetry_core::PROJECT_NAME;
use time::{OffsetDateTime, UtcOffset, format_description};

use crate::{
    devices,
    doomscroll::{self, DoomscrollConfig, DoomscrollQuery, DoomscrollSession},
    queries::{
        self, ConnectorView, CoverageQuery, CoverageView, DeviceView, EventQuery, GapKind,
        HubRichOverview, MergedEvent, MusicSummary, StepsSummary, TimelineItem,
    },
    sleep::{self, SleepSummaryResponse},
};

/// Vendored pre-built htmx 2.0.4 embedded in the server binary (no CDN).
const HTMX_JS: &str = include_str!("../assets/htmx.min.js");

const BASE_CSS: &str = r#"
:root {
  color-scheme: dark;
  --bg: #0b0f17;
  --surface: #121824;
  --surface-2: #182131;
  --border: #253147;
  --text: #e6edf6;
  --text-dim: #94a3b8;
  --text-muted: #64748b;
  --ok: #34d399;
  --ok-bg: rgba(52, 211, 153, 0.14);
  --cyan: #38bdf8;
  --cyan-bg: rgba(56, 189, 248, 0.14);
  --violet: #a78bfa;
  --violet-bg: rgba(167, 139, 250, 0.14);
  --warn: #fbbf24;
  --warn-bg: rgba(251, 191, 36, 0.14);
  --err: #f87171;
  --err-bg: rgba(248, 113, 113, 0.14);
  --radius: 14px;
  font-family: Inter, ui-sans-serif, system-ui, -apple-system, Segoe UI, sans-serif;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  background: radial-gradient(1200px 500px at 20% -10%, rgba(56, 189, 248, 0.08), transparent 60%),
              radial-gradient(900px 450px at 85% 0%, rgba(167, 139, 250, 0.07), transparent 55%),
              var(--bg);
  color: var(--text);
  line-height: 1.5;
}
a { color: var(--cyan); text-decoration: none; }
a:hover { text-decoration: underline; }
.shell { max-width: 1120px; margin: 0 auto; padding: 1.5rem 1.25rem 3rem; }
.topbar {
  display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center;
  gap: 1rem; padding-bottom: 1.15rem; margin-bottom: 1.25rem;
  border-bottom: 1px solid var(--border);
}
.brand { display: flex; align-items: center; gap: 0.75rem; }
.brand-dot {
  width: 11px; height: 11px; border-radius: 999px;
  background: var(--ok); box-shadow: 0 0 0 4px var(--ok-bg);
}
h1 { margin: 0; font-size: 1.35rem; font-weight: 700; letter-spacing: -0.02em; }
.subtitle { margin: 0.15rem 0 0; color: var(--text-dim); font-size: 0.86rem; }
.api-nav { display: flex; flex-wrap: wrap; gap: 0.4rem; }
.api-pill {
  padding: 0.28rem 0.65rem; border-radius: 999px; font-size: 0.76rem;
  background: var(--surface); border: 1px solid var(--border); color: var(--text-dim);
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
}
.api-pill:hover { color: var(--text); border-color: var(--cyan); text-decoration: none; }

.kpi-grid {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
  gap: 0.85rem; margin-bottom: 1rem;
}
.two-col {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(340px, 1fr));
  gap: 0.85rem; margin-bottom: 1rem;
}
.card {
  background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
  padding: 1rem 1.1rem;
}
.kpi-card { display: flex; flex-direction: column; gap: 0.35rem; }
.kpi-label {
  display: flex; justify-content: space-between; align-items: center;
  color: var(--text-dim); font-size: 0.8rem; font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em;
}
.kpi-value {
  font-size: 1.75rem; font-weight: 700; letter-spacing: -0.03em;
  font-variant-numeric: tabular-nums;
}
.kpi-sub { font-size: 0.82rem; color: var(--text-dim); }
.section-head {
  display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center;
  gap: 0.5rem; margin-bottom: 0.75rem;
}
.section-title { font-weight: 650; font-size: 0.96rem; }

.pill {
  display: inline-flex; align-items: center; gap: 0.25rem;
  padding: 0.14rem 0.52rem; border-radius: 999px; font-size: 0.73rem; font-weight: 600;
  border: 1px solid var(--border); background: var(--surface-2); color: var(--text-dim);
  font-variant-numeric: tabular-nums;
}
.pill-ok { background: var(--ok-bg); color: var(--ok); border-color: rgba(52, 211, 153, 0.35); }
.pill-cyan { background: var(--cyan-bg); color: var(--cyan); border-color: rgba(56, 189, 248, 0.35); }
.pill-violet { background: var(--violet-bg); color: var(--violet); border-color: rgba(167, 139, 250, 0.35); }
.pill-warn { background: var(--warn-bg); color: var(--warn); border-color: rgba(251, 191, 36, 0.35); }
.pill-err { background: var(--err-bg); color: var(--err); border-color: rgba(248, 113, 113, 0.35); }

.cov-list { display: flex; flex-direction: column; gap: 0.7rem; }
.cov-row { display: flex; flex-direction: column; gap: 0.3rem; }
.cov-row-head {
  display: flex; justify-content: space-between; gap: 0.5rem; font-size: 0.84rem;
  font-variant-numeric: tabular-nums;
}
.cov-bar {
  display: flex; height: 8px; width: 100%; border-radius: 999px;
  overflow: hidden; background: var(--surface-2);
}
.seg-obs { background: var(--ok); }
.seg-asleep { background: #475569; }
.seg-paused { background: var(--warn); }
.seg-stopped { background: #fb923c; }
.seg-missing { background: var(--err); }
.cov-meta { font-size: 0.78rem; color: var(--text-dim); font-variant-numeric: tabular-nums; }

.devices-strip {
  display: flex; flex-wrap: wrap; gap: 0.6rem; margin-bottom: 1rem;
}
.dev-chip {
  display: inline-flex; align-items: center; gap: 0.45rem;
  padding: 0.42rem 0.75rem; border-radius: 999px;
  background: var(--surface); border: 1px solid var(--border);
  font-size: 0.82rem; font-variant-numeric: tabular-nums;
}
.dot { width: 8px; height: 8px; border-radius: 999px; background: var(--ok); }
.dot-warn { background: var(--warn); }

.filters-card {
  display: flex; flex-wrap: wrap; gap: 0.75rem; align-items: end;
  background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
  padding: 0.85rem 1rem; margin-bottom: 0.85rem;
}
label { display: flex; flex-direction: column; font-size: 0.78rem; color: var(--text-dim); gap: 0.3rem; font-weight: 500; }
select, input[type="text"], input[type="number"] {
  background: var(--surface-2); color: var(--text); border: 1px solid var(--border);
  border-radius: 8px; padding: 0.45rem 0.65rem; font-size: 0.86rem;
}
button {
  background: var(--cyan); color: #06131f; font-weight: 650; border: none;
  border-radius: 8px; padding: 0.48rem 0.9rem; font-size: 0.86rem; cursor: pointer;
}
button:hover { filter: brightness(1.08); }
button.btn-subtle { background: var(--surface-2); color: var(--text); border: 1px solid var(--border); }

.meta-bar { font-size: 0.82rem; color: var(--text-dim); margin: 0.25rem 0 0.7rem; font-variant-numeric: tabular-nums; }
.event-list { display: flex; flex-direction: column; gap: 0.55rem; }
.event-card {
  background: var(--surface); border: 1px solid var(--border); border-radius: 12px;
  padding: 0.75rem 0.95rem;
}
.event-card-quiet { background: #0f1520; border-color: #1d2738; }
.event-top {
  display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center;
  gap: 0.5rem;
}
.event-left { display: flex; flex-wrap: wrap; align-items: center; gap: 0.45rem; }
.event-title { font-weight: 600; font-size: 0.93rem; }
.event-right { display: flex; align-items: center; gap: 0.5rem; font-size: 0.82rem; color: var(--text-dim); font-variant-numeric: tabular-nums; }
.event-sub { font-size: 0.81rem; color: var(--text-dim); margin-top: 0.25rem; font-variant-numeric: tabular-nums; }

.gap-card {
  border: 1px dashed var(--border); border-radius: 12px; padding: 0.65rem 0.95rem;
  font-size: 0.84rem; background: rgba(18, 24, 36, 0.55);
}
.gap-unexplained { border-color: var(--warn); background: rgba(251, 191, 36, 0.06); }

details.tech-details { margin-top: 0.4rem; }
details.tech-details > summary {
  cursor: pointer; font-size: 0.76rem; color: var(--text-muted); user-select: none;
}
details.tech-details > summary:hover { color: var(--text-dim); }
pre.json {
  margin: 0.4rem 0 0; padding: 0.55rem 0.65rem; background: #090d14;
  border: 1px solid var(--border); border-radius: 8px;
  font-size: 0.76rem; color: #cbd5e1; overflow-x: auto;
}
.doom-form {
  margin-top: 0.6rem; display: flex; flex-wrap: wrap; gap: 0.55rem; align-items: flex-end;
}
.doom-session { font-size: 0.84rem; padding: 0.35rem 0; border-bottom: 1px solid #1d2738; }
.doom-session:last-of-type { border-bottom: none; }
.empty {
  padding: 2rem; border: 1px dashed var(--border); border-radius: var(--radius);
  text-align: center; color: var(--text-dim);
}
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

/// `GET /` — server-rendered hub overview and timeline using Maud and htmx.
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
    let devices_list = queries::list_device_views(&pool)
        .await
        .map_err(internal_err)?;
    let music_summary = queries::get_music_summary(&pool)
        .await
        .map_err(internal_err)?;
    let steps_summary = queries::get_steps_summary(&pool)
        .await
        .map_err(internal_err)?;
    let rich = queries::get_hub_rich_overview(&pool)
        .await
        .map_err(internal_err)?;
    let sleep_summary = sleep::compute_inferred_sleep(&pool, 7)
        .await
        .map_err(internal_err)?;
    let connectors = queries::list_connectors(&pool)
        .await
        .map_err(internal_err)?;
    let coverage = queries::list_coverage(&pool, &CoverageQuery { limit: Some(8), ..Default::default() })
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
                title { (PROJECT_NAME) " — Overview & Timeline" }
                style { (maud::PreEscaped(BASE_CSS)) }
                script src="/static/htmx.min.js" {}
            }
            body {
                main class="shell" {
                    header class="topbar" {
                        div class="brand" {
                            span class="brand-dot" aria-hidden="true" {}
                            div {
                                h1 { (PROJECT_NAME) }
                                p class="subtitle" { "Self-hosted Tailscale activity, phone steps, coverage & music hub" }
                            }
                        }
                        nav class="api-nav" aria-label="JSON API endpoints" {
                            a class="api-pill" href="/v1/events" { "/v1/events" }
                            a class="api-pill" href="/v1/devices" { "/v1/devices" }
                            a class="api-pill" href="/v1/coverage" { "/v1/coverage" }
                            a class="api-pill" href="/v1/doomscroll" { "/v1/doomscroll" }
                            a class="api-pill" href="/v1/sleep" { "/v1/sleep" }
                            a class="api-pill" href="/v1/connectors" { "/v1/connectors" }
                        }
                    }

                    (render_kpi_grid(&coverage, &steps_summary, &rich, &sleep_summary, &music_summary, &connectors))
                    (render_devices_strip(&devices_list))

                    div class="two-col" {
                        (render_coverage_summary(&coverage))
                        (render_doomscroll_summary(&doom_cfg, &doom_sessions))
                    }

                    form class="filters-card"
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
                                @for dev in &devices_list {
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

fn verify_same_origin(headers: &HeaderMap) -> Result<(), Response> {
    if let Some(fetch_site) = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        && matches!(fetch_site.to_ascii_lowercase().as_str(), "cross-site" | "none")
    {
        return Err((
            StatusCode::FORBIDDEN,
            "cross-site POST rejected by CSRF guard",
        )
            .into_response());
    }

    let Some(host) = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty())
    else {
        return Err((StatusCode::FORBIDDEN, "missing Host header").into_response());
    };

    let authority_of = |url_or_origin: &str| -> Option<String> {
        let rest = url_or_origin
            .trim()
            .strip_prefix("http://")
            .or_else(|| url_or_origin.trim().strip_prefix("https://"))?;
        let auth = rest.split('/').next()?.trim();
        if auth.is_empty() {
            None
        } else {
            Some(auth.to_ascii_lowercase())
        }
    };

    let host_lower = host.to_ascii_lowercase();
    if let Some(origin_val) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if authority_of(origin_val).as_deref() == Some(host_lower.as_str()) {
            return Ok(());
        }
        return Err((
            StatusCode::FORBIDDEN,
            "Origin mismatch on POST /settings/doomscroll",
        )
            .into_response());
    }

    if let Some(referer_val) = headers.get(header::REFERER).and_then(|v| v.to_str().ok()) {
        if authority_of(referer_val).as_deref() == Some(host_lower.as_str()) {
            return Ok(());
        }
        return Err((
            StatusCode::FORBIDDEN,
            "Referer mismatch on POST /settings/doomscroll",
        )
            .into_response());
    }

    Err((
        StatusCode::FORBIDDEN,
        "missing Origin or Referer header on settings POST",
    )
        .into_response())
}

/// `POST /settings/doomscroll` — saves feed package list and threshold directly into SQLite (no JS, no restart).
pub async fn update_doomscroll_settings(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
    Form(form): Form<DoomscrollSettingsForm>,
) -> Result<Redirect, Response> {
    verify_same_origin(&headers)?;
    doomscroll::save_config(&pool, Some(&form.packages), Some(form.threshold_mins))
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid doomscroll settings: {e}")).into_response())?;
    Ok(Redirect::to("/"))
}

fn render_kpi_grid(
    coverage: &[CoverageView],
    steps: &StepsSummary,
    rich: &HubRichOverview,
    sleep: &SleepSummaryResponse,
    music: &MusicSummary,
    connectors: &[ConnectorView],
) -> Markup {
    let latest_laptop = coverage.iter().find(|c| c.device_kind == "laptop");
    let latest_phone = coverage.iter().find(|c| c.device_kind == "phone");

    html! {
        section class="kpi-grid" aria-label="Daily overview" {
            article class="card kpi-card" {
                div class="kpi-label" {
                    span { "Laptop Focus" }
                    @if let Some(bat) = rich.laptop_battery_pct {
                        @let ac_tag = if rich.laptop_on_ac == Some(true) { " AC" } else { " Bat" };
                        span class="pill pill-ok" { (bat) "%" (ac_tag) }
                    } @else if let Some(l) = latest_laptop {
                        span class="pill pill-ok" { (l.device_name) }
                    }
                }
                @if let Some(l) = latest_laptop {
                    div class="kpi-value" { (format_duration(l.observed_secs * 1000)) }
                    div class="kpi-sub" {
                        @if !rich.laptop_categories.is_empty() {
                            @for (i, c) in rich.laptop_categories.iter().take(3).enumerate() {
                                @if i > 0 { " · " }
                                (c.category) " " (format_duration(c.duration_secs * 1000))
                            }
                        } @else {
                            (l.day) " · asleep " (format_duration(l.asleep_secs * 1000))
                        }
                        @if rich.laptop_audio_playing || rich.laptop_mic_in_use {
                            " · media/call active"
                        }
                    }
                } @else {
                    div class="kpi-value" { "—" }
                    div class="kpi-sub" { "No laptop coverage yet" }
                }
            }

            article class="card kpi-card" {
                div class="kpi-label" {
                    span { "Phone Active" }
                    @if let Some(bat) = rich.phone_battery_pct {
                        @let chg = if rich.phone_is_charging == Some(true) { " ⚡" } else { "" };
                        span class="pill pill-cyan" { (bat) "%" (chg) }
                    } @else if let Some(p) = latest_phone {
                        span class="pill pill-cyan" { (p.device_name) }
                    }
                }
                @if let Some(p) = latest_phone {
                    div class="kpi-value" { (format_duration(p.observed_secs * 1000)) }
                    div class="kpi-sub" {
                        "standby " (format_duration(p.asleep_secs * 1000))
                        " · " (rich.phone_notifications_today) " ping(s)"
                    }
                } @else {
                    div class="kpi-value" { "—" }
                    div class="kpi-sub" { "No phone coverage yet" }
                }
            }

            article class="card kpi-card" {
                div class="kpi-label" {
                    span { "Steps Today" }
                    span class="pill pill-cyan" { "Health Connect" }
                }
                div class="kpi-value" { (steps.steps_today) }
                div class="kpi-sub" {
                    "7d total: " (steps.steps_last_7d)
                    @if let Some(origin) = &steps.primary_origin {
                        " · " (origin)
                    }
                }
            }

            article class="card kpi-card" {
                div class="kpi-label" {
                    span { "Sleep Estimate" }
                    span class="pill pill-violet" { "Rough est." }
                }
                @if let Some(last_night) = sleep.nights.first() {
                    div class="kpi-value" { (format_duration(last_night.duration_secs * 1000)) }
                    div class="kpi-sub" {
                        (last_night.wake_day)
                        " · 7d avg " (format_duration(sleep.avg_sleep_secs * 1000))
                    }
                } @else {
                    div class="kpi-value" { "—" }
                    div class="kpi-sub" { "Inferred once >= 3h overnight screen-off recorded" }
                }
            }

            (render_music_summary(music, connectors))
        }
    }
}

fn render_devices_strip(devices_list: &[DeviceView]) -> Markup {
    if devices_list.is_empty() {
        return html! {};
    }
    let now_ms = devices::now_utc_ms();

    html! {
        div class="devices-strip" aria-label="Registered devices" {
            @for d in devices_list {
                @let rel = d.last_seen_utc_ms.map(|ts| format_relative_age(now_ms, ts)).unwrap_or_else(|| "never".to_owned());
                @let dot_cls = if d.revoked { "dot dot-warn" } else { "dot" };
                div class="dev-chip" {
                    span class=(dot_cls) aria-hidden="true" {}
                    strong { (d.name) }
                    span class="pill" { (d.kind) }
                    span style="color:var(--text-dim)" { "seen " (rel) " · seq " (d.last_seq) }
                }
            }
        }
    }
}

fn render_doomscroll_summary(cfg: &DoomscrollConfig, sessions: &[DoomscrollSession]) -> Markup {
    let pkg_csv = cfg.packages.join(", ");
    html! {
        section class="card" {
            div class="section-head" {
                span class="section-title" { "Doomscroll Monitor" }
                @if sessions.is_empty() {
                    span class="pill pill-ok" { "0 sessions >= " (cfg.threshold_mins) "m" }
                } @else {
                    span class="pill pill-warn" { (sessions.len()) " session(s) >= " (cfg.threshold_mins) "m" }
                }
            }
            @if sessions.is_empty() {
                p class="kpi-sub" style="margin:0 0 0.45rem;" {
                    "No continuous feed stretches >= " (cfg.threshold_mins) "m detected across tracked apps."
                }
            } @else {
                @for s in sessions.iter().take(5) {
                    div class="doom-session" {
                        strong { (s.device_name) }
                        " · " (format_duration(s.active_duration_secs * 1000))
                        " (" (format_local_time(s.start_utc_ms, s.tz_offset_secs)) ")"
                        @if !s.packages.is_empty() {
                            " — "
                            @for (i, p) in s.packages.iter().take(3).enumerate() {
                                @if i > 0 { ", " }
                                (p.package) " " (format_duration(p.duration_secs * 1000))
                            }
                        }
                    }
                }
            }
            details class="tech-details" {
                summary {
                    "Edit feed packages & threshold (" (cfg.packages.len()) " packages, " (cfg.threshold_mins) "m)"
                }
                form method="post" action="/settings/doomscroll" class="doom-form" {
                    label style="flex:1 1 260px;" {
                        "Feed packages (comma-separated)"
                        input type="text" name="packages" value=(pkg_csv) style="width:100%;" {}
                    }
                    label {
                        "Threshold (mins)"
                        input type="number" name="threshold_mins" min="1" max="720" value=(cfg.threshold_mins) style="width:5.2rem;" {}
                    }
                    button type="submit" { "Save" }
                }
                div style="margin-top:0.35rem;color:var(--text-muted);font-size:0.76rem;" {
                    "Optional (off by default): " (doomscroll::OPTIONAL_FEED_PACKAGES.join(", "))
                }
            }
        }
    }
}

fn render_coverage_summary(coverage: &[CoverageView]) -> Markup {
    if coverage.is_empty() {
        return html! {
            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Device Coverage" }
                }
                p class="kpi-sub" style="margin:0;" { "Coverage rows appear once devices send events." }
            }
        };
    }

    html! {
        section class="card" {
            div class="section-head" {
                span class="section-title" { "Device Coverage" }
                span class="pill" { "Derived from events" }
            }
            div class="cov-list" {
                @for row in coverage {
                    @let total = (row.observed_secs + row.asleep_secs + row.paused_secs + row.agent_stopped_secs + row.missing_secs).max(1) as f64;
                    @let p_obs = (row.observed_secs as f64 / total) * 100.0;
                    @let p_asl = (row.asleep_secs as f64 / total) * 100.0;
                    @let p_pau = (row.paused_secs as f64 / total) * 100.0;
                    @let p_stp = (row.agent_stopped_secs as f64 / total) * 100.0;
                    @let p_mis = (row.missing_secs as f64 / total) * 100.0;
                    @let asleep_label = if row.device_kind == "phone" { "standby " } else { "asleep " };
                    div class="cov-row" {
                        div class="cov-row-head" {
                            span {
                                strong { (row.device_name) }
                                " · " (row.day)
                            }
                            span style="color:var(--text-dim)" { (row.event_count) " events" }
                        }
                        div class="cov-bar" role="img" aria-label="Coverage breakdown bar" {
                            @if row.observed_secs > 0 {
                                div class="seg-obs" style=(format!("width:{p_obs:.2}%")) title=(format!("Observed {}", format_duration(row.observed_secs * 1000))) {}
                            }
                            @if row.asleep_secs > 0 {
                                div class="seg-asleep" style=(format!("width:{p_asl:.2}%")) title=(format!("{} {}", if row.device_kind == "phone" { "Standby" } else { "Asleep/Off" }, format_duration(row.asleep_secs * 1000))) {}
                            }
                            @if row.paused_secs > 0 {
                                div class="seg-paused" style=(format!("width:{p_pau:.2}%")) title=(format!("Paused {}", format_duration(row.paused_secs * 1000))) {}
                            }
                            @if row.agent_stopped_secs > 0 {
                                div class="seg-stopped" style=(format!("width:{p_stp:.2}%")) title=(format!("Stopped {}", format_duration(row.agent_stopped_secs * 1000))) {}
                            }
                            @if row.missing_secs > 0 {
                                div class="seg-missing" style=(format!("width:{p_mis:.2}%")) title=(format!("Missing {}", format_duration(row.missing_secs * 1000))) {}
                            }
                        }
                        div class="cov-meta" {
                            "observed " (format_duration(row.observed_secs * 1000))
                            " · " (asleep_label) (format_duration(row.asleep_secs * 1000))
                            @if row.paused_secs > 0 {
                                " · paused " (format_duration(row.paused_secs * 1000))
                            }
                            @if row.agent_stopped_secs > 0 {
                                " · stopped " (format_duration(row.agent_stopped_secs * 1000))
                            }
                            @if row.missing_secs > 0 {
                                " · " span style="color:var(--err)" { "missing " (format_duration(row.missing_secs * 1000)) }
                            } @else {
                                " · missing 0s"
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_timeline_list(items: &[TimelineItem], raw_count: usize) -> Markup {
    html! {
        div class="meta-bar" {
            "Showing " (items.len()) " timeline item(s) merged from " (raw_count) " stored event(s), newest first."
        }
        @if items.is_empty() {
            div class="empty" {
                "No events match the current filter. Connect a device or clear filters."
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
    let (class_name, pill_cls, title, badge) = match kind {
        GapKind::DeviceAsleepOrOff => (
            "gap-card",
            "pill",
            format!("{device_name} asleep / powered off ({dur})"),
            "asleep/off",
        ),
        GapKind::PhoneStandby => (
            "gap-card",
            "pill",
            format!("{device_name} standby ({dur})"),
            "standby",
        ),
        GapKind::Paused => (
            "gap-card",
            "pill pill-warn",
            format!("{device_name} collection paused ({dur})"),
            "paused",
        ),
        GapKind::AgentStopped => (
            "gap-card",
            "pill pill-warn",
            format!("{device_name} collector stopped ({dur})"),
            "stopped",
        ),
        GapKind::Unexplained => (
            "gap-card gap-unexplained",
            "pill pill-err",
            format!("Unexplained gap on {device_name} ({dur})"),
            "unexplained gap",
        ),
    };

    html! {
        div class=(class_name) {
            div class="event-top" {
                div class="event-left" {
                    strong { (title) }
                    span class=(pill_cls) { (badge) }
                }
                div class="event-right" {
                    (start_str) " → " (end_str)
                }
            }
        }
    }
}

fn render_music_summary(summary: &MusicSummary, connectors: &[ConnectorView]) -> Markup {
    let lb = connectors.iter().find(|c| c.connector == "listenbrainz");
    if summary.total_listens == 0 && lb.is_none() {
        return html! {
            article class="card kpi-card" {
                div class="kpi-label" {
                    span { "Music (ListenBrainz)" }
                    span class="pill" { "Off" }
                }
                div class="kpi-value" { "0" }
                div class="kpi-sub" { "No ListenBrainz listens imported yet" }
            }
        };
    }

    html! {
        article class="card kpi-card" {
            div class="kpi-label" {
                span {
                    "Music (ListenBrainz)"
                }
                @if let Some(c) = lb {
                    @if c.last_error.is_some() {
                        span class="pill pill-warn" { "Error" }
                    } @else if c.backfill_done {
                        span class="pill pill-violet" { "Synced" }
                    } @else {
                        span class="pill pill-cyan" { "Backfilling" }
                    }
                }
            }
            div class="kpi-value" { (summary.total_listens) }
            div class="kpi-sub" {
                (summary.listens_last_24h) " last 24h · "
                a href="/?source=listenbrainz" { "Show music timeline" }
                @if !summary.top_artists.is_empty() {
                    div style="margin-top:0.2rem;color:var(--text-muted);" {
                        "Top: "
                        @for (idx, a) in summary.top_artists.iter().take(3).enumerate() {
                            @if idx > 0 { ", " }
                            (a.artist_name) " (" (a.listen_count) ")"
                        }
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

    let (title, pill_cls, quiet) = summarize_event(ev);

    html! {
        article class=(if quiet { "event-card event-card-quiet" } else { "event-card" }) {
            div class="event-top" {
                div class="event-left" {
                    span class="event-title" { (title) }
                    span class=(pill_cls) { (ev.kind) }
                    @if let Some(dev_name) = &ev.device_name {
                        span class="pill" { (dev_name) }
                    }
                    @if merged.segment_count > 1 {
                        span class="pill pill-cyan" { (merged.segment_count) " merged" }
                    }
                    @if has_skew {
                        span class="pill pill-warn" { "future_timestamp" }
                    }
                }
                div class="event-right" {
                    @if duration_ms > 0 && ev.kind != "steps" {
                        strong style="color:var(--text)" { (format_duration(duration_ms)) }
                    }
                    span { (local_time) }
                }
            }

            @if let Some(sub) = event_subtitle(ev) {
                div class="event-sub" { (sub) }
            }

            details class="tech-details" {
                summary { "Technical details" }
                div class="event-sub" {
                    "source=" (ev.source)
                    " · id=" (ev.id)
                    @if let Some(seq) = ev.seq {
                        " · seq=" (seq)
                    }
                    @if let Some(epoch) = &ev.epoch {
                        " · epoch=" (epoch)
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
}

fn summarize_event(ev: &crate::queries::EventView) -> (String, &'static str, bool) {
    match ev.kind.as_str() {
        "listen" => {
            let track = ev.metadata.get("track_name").and_then(Value::as_str);
            let artist = ev.metadata.get("artist_name").and_then(Value::as_str);
            let label = match (track, artist) {
                (Some(t), Some(a)) => format!("{t} — {a}"),
                _ => "Music listen".to_owned(),
            };
            (label, "pill pill-violet", false)
        }
        "screen_session" => {
            let app = ev.metadata.get("app").and_then(Value::as_str);
            let pkg = ev.metadata.get("package").and_then(Value::as_str);
            let label = match (app, pkg) {
                (Some("(private)"), _) | (_, Some("(private)")) => "(private) app".to_owned(),
                (Some(a), Some(p)) if !a.eq_ignore_ascii_case(p) => format!("{a} ({p})"),
                (Some(a), _) => a.to_owned(),
                (None, Some(p)) => p.to_owned(),
                _ => "Phone session".to_owned(),
            };
            (label, "pill pill-cyan", false)
        }
        "app_focus" => {
            let app = ev
                .metadata
                .get("app")
                .and_then(Value::as_str)
                .unwrap_or("Laptop focus");
            let cat = queries::classify_laptop_app(app);
            (format!("{app} [{cat}]"), "pill pill-ok", false)
        }
        "steps" => {
            let count = ev.value.unwrap_or(0.0).round() as i64;
            let origin = ev
                .metadata
                .get("origin_package")
                .and_then(Value::as_str)
                .unwrap_or("health.connect");
            (format!("+{count} steps ({origin})"), "pill pill-cyan", false)
        }
        "notification_summary" => {
            let pkg = ev
                .metadata
                .get("app")
                .and_then(Value::as_str)
                .or_else(|| ev.metadata.get("package").and_then(Value::as_str))
                .unwrap_or("app");
            let count = ev
                .metadata
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| ev.value.unwrap_or(0.0).round() as u64);
            (format!("{count} notification(s) · {pkg}"), "pill pill-violet", true)
        }
        "battery_sample" => {
            let pct = ev
                .metadata
                .get("battery_pct")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| ev.value.unwrap_or(0.0).round() as u64);
            let chg = ev
                .metadata
                .get("is_charging")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let src = ev
                .metadata
                .get("charge_source")
                .and_then(Value::as_str)
                .unwrap_or("battery");
            let label = if chg {
                format!("Phone battery {pct}% (charging via {src})")
            } else {
                format!("Phone battery {pct}% (discharging)")
            };
            (label, "pill", true)
        }
        "screen_state" => {
            let state = ev
                .metadata
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("screen_state");
            (format!("Screen: {state}"), "pill", true)
        }
        "usage_checkpoint" => {
            let trig = ev
                .metadata
                .get("trigger")
                .and_then(Value::as_str)
                .unwrap_or("sync");
            let sessions = ev
                .metadata
                .get("sessions_emitted")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            (
                format!("Usage checkpoint ({trig}, {sessions} sessions)"),
                "pill",
                true,
            )
        }
        "device_lifecycle" => {
            let state = ev
                .metadata
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("lifecycle");
            (format!("Device: {state}"), "pill pill-warn", true)
        }
        "system_sample" => {
            let cpu = ev.metadata.get("cpu_pct").and_then(Value::as_f64);
            let ram = ev.metadata.get("ram_used_mb").and_then(Value::as_u64);
            let net_rx = ev.metadata.get("net_rx_kb_s").and_then(Value::as_f64);
            let net_tx = ev.metadata.get("net_tx_kb_s").and_then(Value::as_f64);
            let bat = ev.metadata.get("battery_pct").and_then(Value::as_u64);
            let slow = ev
                .metadata
                .get("slowdown")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut summary = match (cpu, ram) {
                (Some(c), Some(r)) => format!("System · CPU {c:.0}% · RAM {:.1} GB", r as f64 / 1024.0),
                _ => "System sample".to_owned(),
            };
            if let (Some(rx), Some(tx)) = (net_rx, net_tx)
                && (rx >= 1.0 || tx >= 1.0)
            {
                summary.push_str(&format!(" · Net ↓{rx:.0} ↑{tx:.0} KB/s"));
            }
            if let Some(b) = bat {
                summary.push_str(&format!(" · {b}%"));
            }
            let pill = if slow { "pill pill-warn" } else { "pill" };
            (summary, pill, !slow)
        }
        _ => (format!("{} · {}", ev.source, ev.kind), "pill", false),
    }
}

fn event_subtitle(ev: &crate::queries::EventView) -> Option<String> {
    match ev.kind.as_str() {
        "listen" => ev
            .metadata
            .get("release_name")
            .and_then(Value::as_str)
            .map(|rel| format!("Album: {rel}")),
        "screen_session" => ev
            .metadata
            .get("closed_reason")
            .and_then(Value::as_str)
            .map(|r| format!("Closed via {r}")),
        "app_focus" => {
            let reason = ev
                .metadata
                .get("closed_reason")
                .and_then(Value::as_str)
                .unwrap_or("focus");
            let mut parts = vec![format!("Closed via {reason}")];
            if let Some(inp) = ev.metadata.get("input_active_secs").and_then(Value::as_u64)
                && inp > 0
            {
                parts.push(format!("input {inp}s"));
            }
            if ev.metadata.get("audio_active").and_then(Value::as_bool) == Some(true) {
                parts.push("audio".to_owned());
            }
            if ev.metadata.get("mic_active").and_then(Value::as_bool) == Some(true) {
                parts.push("mic".to_owned());
            }
            Some(parts.join(" · "))
        }
        _ => None,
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
        "[year]-[month]-[day] [hour]:[minute]:[second]",
    ) else {
        return local_dt.to_string();
    };
    local_dt.format(&fmt).unwrap_or_else(|_| local_dt.to_string())
}

pub(crate) fn format_duration(duration_ms: i64) -> String {
    if duration_ms <= 0 {
        return "0s".to_owned();
    }
    if duration_ms < 1000 {
        return format!("{duration_ms}ms");
    }
    let secs = duration_ms / 1000;
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{}m {}s", mins, secs % 60);
    }
    let hrs = mins / 60;
    format!("{}h {}m", hrs, mins % 60)
}

fn format_relative_age(now_ms: i64, ts_ms: i64) -> String {
    let diff_secs = ((now_ms - ts_ms) / 1000).max(0);
    if diff_secs < 60 {
        return "just now".to_owned();
    }
    if diff_secs < 3600 {
        return format!("{}m ago", diff_secs / 60);
    }
    format!("{}h ago", diff_secs / 3600)
}

fn internal_err(err: sqlx::Error) -> Response {
    tracing::error!(error = %err, "dashboard query failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("database query error: {err}"),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::{Request, StatusCode, header}};
    use tower::ServiceExt;

    use crate::{build_router, db, doomscroll};

    #[tokio::test]
    async fn post_settings_doomscroll_enforces_same_origin_csrf_guard() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_dashboard_csrf_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let app = build_router(pool.clone());

        let send = |origin: Option<&str>, referer: Option<&str>, sec_fetch: Option<&str>| {
            let mut builder = Request::builder()
                .method("POST")
                .uri("/settings/doomscroll")
                .header(header::HOST, "100.75.204.81:8080")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(o) = origin {
                builder = builder.header(header::ORIGIN, o);
            }
            if let Some(r) = referer {
                builder = builder.header(header::REFERER, r);
            }
            if let Some(s) = sec_fetch {
                builder = builder.header("sec-fetch-site", s);
            }
            let req = builder
                .body(Body::from("packages=com.instagram.android&threshold_mins=15"))
                .unwrap();
            app.clone().oneshot(req)
        };

        // Cross-origin request must fail with 403 and NOT mutate DB.
        let r_evil = send(Some("https://evil.example"), None, Some("cross-site"))
            .await
            .unwrap();
        assert_eq!(r_evil.status(), StatusCode::FORBIDDEN);

        // Missing Origin and Referer must fail with 403.
        let r_missing = send(None, None, None).await.unwrap();
        assert_eq!(r_missing.status(), StatusCode::FORBIDDEN);

        // Null origin must fail with 403.
        let r_null = send(Some("null"), None, None).await.unwrap();
        assert_eq!(r_null.status(), StatusCode::FORBIDDEN);

        // Same-origin tailnet POST succeeds with 303 redirect and updates DB.
        let r_ok = send(
            Some("http://100.75.204.81:8080"),
            Some("http://100.75.204.81:8080/"),
            Some("same-origin"),
        )
        .await
        .unwrap();
        assert_eq!(r_ok.status(), StatusCode::SEE_OTHER);
        let cfg = doomscroll::load_saved_config(&pool).await.unwrap().unwrap();
        assert_eq!(cfg.threshold_mins, 15);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
