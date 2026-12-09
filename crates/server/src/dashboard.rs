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
    analytics::{self, AnalyticsSummaryResponse},
    charts, devices,
    doomscroll::{self, DoomscrollConfig, DoomscrollQuery, DoomscrollSession},
    queries::{
        self, AppDuration, ConnectorView, CoverageQuery, CoverageView, DayInsights, DeviceView,
        EventQuery, GapKind, HubRichOverview, MergedEvent, MusicSummary, StepsSummary,
        TimelineItem,
    },
    sleep::{self, IdleSuspectedBlock, SleepOverrideDecision, SleepSummaryResponse},
};

/// Vendored pre-built htmx 2.0.4 and uPlot 1.6.31 embedded in the server binary (no CDN).
const HTMX_JS: &str = include_str!("../assets/htmx.min.js");
const UPLOT_JS: &str = include_str!("../assets/uPlot.iife.min.js");
const UPLOT_CSS: &str = include_str!("../assets/uPlot.min.css");

const BASE_CSS: &str = r#"
:root {
  color-scheme: light;
  --bg: #fafafa;
  --sidebar-bg: #111111;
  --sidebar-surface: #1b1b1f;
  --sidebar-border: #27272a;
  --sidebar-text: #fafafa;
  --sidebar-dim: #a1a1aa;
  --surface: #ffffff;
  --surface-2: #f4f4f5;
  --border: #e4e4e7;
  --border-soft: rgba(17, 17, 17, 0.06);
  --text: #111111;
  --text-dim: #52525b;
  --text-muted: #71717a;
  --accent: #2563eb;
  --accent-bg: rgba(37, 99, 235, 0.10);
  --accent-soft: rgba(37, 99, 235, 0.10);
  --neutral-bg: rgba(17, 17, 17, 0.08);
  --sky: #2563eb;
  --sky-bg: rgba(37, 99, 235, 0.09);
  --slate: #3f3f46;
  --slate-bg: rgba(63, 63, 70, 0.10);
  --amber: #d97706;
  --amber-bg: rgba(245, 158, 11, 0.12);
  --coral: #dc2626;
  --coral-bg: rgba(220, 38, 38, 0.10);
  --ok: #10b981;
  --radius: 16px;
}
* { box-sizing: border-box; }
html, body {
  margin: 0; padding: 0;
  background: var(--bg);
  color: var(--text);
  font-family: "Inter", "Plus Jakarta Sans", "Segoe UI Variable", "Segoe UI", system-ui, sans-serif;
  line-height: 1.5;
  -webkit-font-smoothing: antialiased;
}
a { color: var(--accent); text-decoration: none; }
a:hover { text-decoration: underline; }

.app-layout {
  display: grid;
  grid-template-columns: 240px minmax(0, 1fr);
  min-height: 100vh;
}
.sidebar {
  background: var(--sidebar-bg);
  color: var(--sidebar-text);
  border-right: 1px solid var(--sidebar-border);
  padding: 1.35rem 1rem;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  position: sticky;
  top: 0;
  height: 100vh;
  overflow-y: auto;
}
.brand {
  display: flex; align-items: center; gap: 0.7rem;
  padding: 0 0.35rem 1.05rem;
}
.brand-ring {
  width: 26px; height: 26px; border-radius: 999px;
  border: 2.5px solid var(--accent);
  flex-shrink: 0;
}
.brand h1 { font-size: 0.98rem; margin: 0; letter-spacing: -0.015em; font-weight: 650; color: #ffffff; }
.brand-sub { font-size: 0.73rem; color: var(--sidebar-dim); margin-top: 1px; }

.nav-group { display: flex; flex-direction: column; gap: 0.25rem; }
.nav-link {
  display: flex; align-items: center; justify-content: space-between;
  padding: 0.56rem 0.75rem; border-radius: 10px;
  color: var(--sidebar-dim); font-size: 0.88rem; font-weight: 500;
  border: 1px solid transparent;
  transition: background 0.15s ease, color 0.15s ease, border-color 0.15s ease;
}
.nav-link:hover { background: var(--sidebar-surface); color: #ffffff; text-decoration: none; }
.nav-link.active {
  background: var(--accent); color: #ffffff;
  font-weight: 600;
}
.nav-link.active .nav-badge { color: rgba(255,255,255,0.85); }
.nav-badge {
  font-size: 0.72rem; color: var(--sidebar-dim); font-variant-numeric: tabular-nums;
}
.nav-ico { flex-shrink: 0; opacity: 0.9; }

.sidebar-foot {
  display: flex; flex-direction: column; gap: 0.7rem;
  padding-top: 0.95rem; border-top: 1px solid var(--sidebar-border);
}
.side-devices { display: flex; flex-direction: column; gap: 0.42rem; }
.side-dev {
  display: flex; align-items: center; justify-content: space-between;
  font-size: 0.77rem; color: var(--sidebar-dim);
  padding: 0.42rem 0.6rem; border-radius: 10px;
  background: var(--sidebar-surface); border: 1px solid var(--sidebar-border);
}
.side-dev strong { color: #ffffff !important; font-weight: 600; }
.dot { width: 7px; height: 7px; border-radius: 999px; background: var(--ok); display: inline-block; margin-right: 0.45rem; }
.dot-warn { background: #f59e0b; }
.live-pill-btn {
  width: 100%; margin-bottom: 0.85rem; cursor: pointer;
  background: var(--sidebar-surface); border: 1px solid var(--sidebar-border);
  color: #ffffff; font-size: 0.77rem; font-weight: 600;
  padding: 0.44rem 0.65rem; border-radius: 10px;
  display: flex; align-items: center; justify-content: space-between;
}
.live-pill-btn[data-live="0"] .dot { background: #71717a; }
.live-pill-btn:hover { border-color: var(--accent); filter: none; }

.main-area {
  max-width: 1180px;
  width: 100%;
  margin: 0 auto;
  padding: 1.5rem 1.75rem 4.5rem;
}

.topbar {
  display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center;
  gap: 0.85rem; margin-bottom: 1.15rem;
}
.page-title { font-size: 1.38rem; font-weight: 700; letter-spacing: -0.025em; margin: 0; color: var(--text); }
.day-switcher {
  display: inline-flex; align-items: center; gap: 0.35rem;
  background: var(--surface); border: 1px solid var(--border);
  padding: 0.28rem 0.45rem; border-radius: 999px;
}
.day-btn {
  display: inline-flex; align-items: center; justify-content: center;
  padding: 0.25rem 0.62rem; border-radius: 999px; font-size: 0.82rem;
  color: var(--text-dim); background: transparent; font-weight: 600;
}
.day-btn:hover { background: var(--surface-2); color: var(--text); text-decoration: none; }
.day-date-form { display: inline-flex; align-items: center; gap: 0.3rem; margin: 0; }
input[type="date"] {
  background: transparent; border: none; color: var(--text);
  font-size: 0.84rem; font-weight: 600; font-family: inherit;
  font-variant-numeric: tabular-nums; padding: 0.15rem 0.25rem; cursor: pointer;
}

.narrative-card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-left: 4px solid var(--accent);
  border-radius: var(--radius);
  padding: 1.05rem 1.25rem;
  margin-bottom: 1.05rem;
}
.narrative-eyebrow {
  font-size: 0.72rem; text-transform: uppercase; letter-spacing: 0.08em;
  color: var(--accent); font-weight: 700; margin-bottom: 0.28rem;
}
.narrative-text {
  font-size: 1.01rem; color: var(--text); margin: 0; font-weight: 500; line-height: 1.55;
}

.kpi-grid {
  display: grid; grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 0.85rem; margin-bottom: 1.05rem;
}
.card {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius); padding: 20px;
}
.card:focus-within { border-color: var(--accent); }
.bento-grid {
  display: grid;
  grid-template-columns: repeat(12, minmax(0, 1fr));
  gap: 18px;
  margin-bottom: 18px;
}
.bento-grid .swimlane-card { margin-bottom: 0; height: 100%; }
.col-12 { grid-column: span 12; }
.col-8 { grid-column: span 8; }
.col-6 { grid-column: span 6; }
.col-4 { grid-column: span 4; }
.col-3 { grid-column: span 3; }
@media (max-width: 1180px) {
  .col-8, .col-4 { grid-column: span 12; }
  .col-3 { grid-column: span 6; }
}
@media (max-width: 720px) {
  .col-6, .col-3 { grid-column: span 12; }
}
.bento-eyebrow {
  font-size: 0.7rem; text-transform: uppercase; letter-spacing: 0.08em;
  color: var(--text-muted); font-weight: 700;
}
.bento-grid > .card { min-width: 0; }
.bento-stat-num {
  font-size: 1.75rem; font-weight: 750; letter-spacing: -0.025em;
  line-height: 1.1; color: var(--text); font-variant-numeric: tabular-nums;
}
.split-bar {
  display: flex; height: 8px; border-radius: 999px; overflow: hidden;
  background: var(--surface-2); margin: 0.55rem 0;
}
.split-laptop { background: #2563eb; }
.split-mobile { background: #93c5fd; }
.device-filter-bar {
  display: grid; grid-template-columns: repeat(3, 1fr); gap: 4px;
  background: var(--sidebar-surface); border: 1px solid var(--sidebar-border);
  padding: 3px; border-radius: 10px; margin-bottom: 0.85rem;
}
.df-btn {
  background: transparent; color: var(--sidebar-dim); border: none;
  border-radius: 7px; padding: 0.28rem 0.35rem; font-size: 0.74rem; font-weight: 600;
  text-align: center; cursor: pointer;
}
.df-btn:hover { color: #ffffff; filter: none; text-decoration: none; }
.df-btn.active { background: var(--accent); color: #ffffff; }
.kpi-card {
  display: flex; flex-direction: column; justify-content: space-between; gap: 0.45rem;
}
.kpi-top {
  display: flex; justify-content: space-between; align-items: center;
  font-size: 0.76rem; color: var(--text-dim); font-weight: 650; letter-spacing: 0.02em;
}
.kpi-mid {
  display: flex; justify-content: space-between; align-items: flex-end; gap: 0.5rem;
}
.kpi-value { font-size: 1.6rem; font-weight: 700; font-variant-numeric: tabular-nums; line-height: 1.15; color: var(--text); }
.kpi-value, .bento-stat-num, .kpi-sub, .app-bar-head, .legend-right { font-variant-numeric: tabular-nums; }
.kpi-sub { font-size: 0.78rem; color: var(--text-dim); font-variant-numeric: tabular-nums; }
.spark-svg { width: 112px; height: 32px; flex-shrink: 0; }
.line-svg { width: 100%; height: 72px; display: block; }

.pill {
  display: inline-flex; align-items: center; gap: 0.3rem;
  padding: 0.16rem 0.55rem; border-radius: 999px;
  font-size: 0.72rem; font-weight: 600;
  background: var(--surface-2); color: var(--text-dim);
  border: 1px solid var(--border);
}
.pill-accent { background: var(--accent-soft); color: var(--accent); border-color: rgba(37, 99, 235, 0.22); }
.pill-neutral { background: var(--neutral-bg); color: var(--text); border-color: var(--border); }
.pill-sky { background: var(--sky-bg); color: var(--accent); border-color: rgba(37, 99, 235, 0.22); }
.pill-slate { background: var(--slate-bg); color: var(--slate); border-color: var(--border); }
.pill-amber { background: var(--amber-bg); color: var(--amber); border-color: rgba(217, 119, 6, 0.25); }
.pill-coral { background: var(--coral-bg); color: var(--coral); border-color: rgba(220, 38, 38, 0.25); }

.swimlane-card {
  position: relative;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius); padding: 20px;
  margin-bottom: 18px;
}
.swim-tip {
  position: fixed; z-index: 60; pointer-events: none;
  background: #111111; color: #ffffff;
  border-radius: 8px; padding: 0.35rem 0.58rem;
  font-size: 0.75rem; font-weight: 500; font-variant-numeric: tabular-nums;
  box-shadow: 0 8px 20px rgba(0,0,0,0.18);
  display: none; white-space: nowrap;
}
.section-head {
  display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center;
  gap: 0.6rem; margin-bottom: 0.75rem;
}
.section-title { font-size: 0.94rem; font-weight: 700; color: var(--text); }
.muted-inline { font-size: 0.78rem; color: var(--text-muted); margin-left: 0.55rem; }
.muted-note { font-size: 0.82rem; color: var(--text-muted); }
.swim-legend { display: flex; flex-wrap: wrap; gap: 0.7rem; font-size: 0.74rem; color: var(--text-dim); }
.leg-item { display: inline-flex; align-items: center; gap: 0.35rem; }
.swimlane-scroll { overflow-x: auto; }
.swim-svg { width: 100%; min-width: 620px; height: auto; display: block; }

.seg-tabs {
  display: inline-flex; background: var(--surface-2); border: 1px solid var(--border);
  border-radius: 999px; padding: 2px; gap: 2px;
}
.seg-btn {
  background: transparent; color: var(--text-dim); border: none;
  border-radius: 999px; padding: 0.2rem 0.58rem; font-size: 0.73rem; font-weight: 600; cursor: pointer;
}
.seg-btn.active { background: var(--text); color: #ffffff; }
.seg-btn:hover { filter: none; color: var(--text); }
.seg-btn.active:hover { color: #ffffff; }

.two-col {
  display: grid; grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 0.9rem; margin-bottom: 1.05rem;
}

.donut-wrap { display: flex; align-items: center; gap: 1.15rem; flex-wrap: wrap; }
.donut-svg { width: 112px; height: 112px; flex-shrink: 0; }
.donut-legend { flex: 1; min-width: 170px; display: flex; flex-direction: column; gap: 0.42rem; }
.legend-row {
  display: flex; justify-content: space-between; align-items: center;
  font-size: 0.81rem; font-variant-numeric: tabular-nums;
}
.legend-left { display: inline-flex; align-items: center; gap: 0.45rem; color: var(--text); }
.legend-right { color: var(--text-dim); }
.legend-dot { width: 8px; height: 8px; border-radius: 999px; display: inline-block; flex-shrink: 0; }

.app-bars { display: flex; flex-direction: column; gap: 0.58rem; }
.app-bar-row { display: flex; flex-direction: column; gap: 0.24rem; }
.app-bar-head {
  display: flex; justify-content: space-between; align-items: center;
  font-size: 0.82rem; font-variant-numeric: tabular-nums;
}
.app-bar-track { height: 7px; border-radius: 999px; background: var(--surface-2); overflow: hidden; }
.app-bar-fill { height: 100%; border-radius: 999px; }

.cov-list { display: flex; flex-direction: column; gap: 0.8rem; }
.cov-row-head {
  display: flex; justify-content: space-between; align-items: center;
  font-size: 0.84rem; margin-bottom: 0.3rem; font-variant-numeric: tabular-nums;
}
.cov-bar {
  display: flex; height: 10px; border-radius: 999px; overflow: hidden;
  background: var(--surface-2); border: 1px solid var(--border);
}
.seg-obs { background: var(--accent); }
.seg-asleep { background: #111111; }
.seg-paused { background: #0ea5e9; }
.seg-stopped { background: #f59e0b; }
.seg-missing { background: #ef4444; }
.cov-meta { font-size: 0.76rem; color: var(--text-dim); margin-top: 0.25rem; font-variant-numeric: tabular-nums; }

.filters-card {
  display: flex; flex-wrap: wrap; gap: 0.75rem; align-items: end;
  background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
  padding: 0.9rem 1.05rem; margin-bottom: 0.9rem;
}
label { display: flex; flex-direction: column; font-size: 0.76rem; color: var(--text-dim); gap: 0.28rem; font-weight: 600; }
select, input[type="text"], input[type="number"] {
  background: var(--surface); color: var(--text); border: 1px solid var(--border);
  border-radius: 10px; padding: 0.45rem 0.68rem; font-size: 0.85rem;
}
button {
  background: var(--accent); color: #ffffff; font-weight: 650; border: none;
  border-radius: 10px; padding: 0.48rem 0.95rem; font-size: 0.85rem; cursor: pointer;
}
button:hover { filter: brightness(0.94); }
button:focus-visible, a:focus-visible, input:focus-visible, select:focus-visible {
  outline: 3px solid rgba(37, 99, 235, 0.45); outline-offset: 2px;
}

.meta-bar { font-size: 0.8rem; color: var(--text-dim); margin: 0.2rem 0 0.7rem; font-variant-numeric: tabular-nums; }
.event-list { display: flex; flex-direction: column; gap: 0.55rem; }
.event-card {
  background: var(--surface); border: 1px solid var(--border); border-radius: 12px;
  padding: 0.75rem 0.95rem;
}
.event-card-quiet { background: #fafafa; border-color: var(--border); }
.event-top { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 0.5rem; }
.event-left { display: flex; flex-wrap: wrap; align-items: center; gap: 0.42rem; }
.event-title { font-weight: 600; font-size: 0.91rem; color: var(--text); }
.event-right { display: flex; align-items: center; gap: 0.5rem; font-size: 0.8rem; color: var(--text-dim); font-variant-numeric: tabular-nums; }
.event-sub { font-size: 0.8rem; color: var(--text-dim); margin-top: 0.25rem; font-variant-numeric: tabular-nums; }

.gap-card {
  border: 1px dashed var(--border); border-radius: 12px; padding: 0.65rem 0.95rem;
  font-size: 0.83rem; background: var(--surface-2);
}
.gap-unexplained { border-color: var(--amber); background: var(--amber-bg); }

details.tech-details { margin-top: 0.35rem; }
details.tech-details > summary { cursor: pointer; font-size: 0.75rem; color: var(--text-muted); user-select: none; }
pre.json {
  margin: 0.4rem 0 0; padding: 0.55rem 0.65rem; background: var(--surface-2);
  border: 1px solid var(--border); border-radius: 10px;
  font-size: 0.75rem; color: var(--text); overflow-x: auto;
}
.doom-form { margin-top: 0.6rem; display: flex; flex-wrap: wrap; gap: 0.55rem; align-items: flex-end; }
.doom-session { font-size: 0.83rem; padding: 0.4rem 0; border-bottom: 1px solid var(--border); }
.doom-session:last-of-type { border-bottom: none; }
.empty {
  padding: 2rem; border: 1px dashed var(--border); border-radius: var(--radius);
  text-align: center; color: var(--text-dim);
}
.mobile-nav { display: none; }

@media (max-width: 960px) {
  .app-layout { grid-template-columns: 1fr; }
  .sidebar { display: none; }
  .main-area { padding: 1rem 1rem 5.4rem; }
  .kpi-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .two-col { grid-template-columns: 1fr; }
  .mobile-nav {
    position: fixed; bottom: 0; left: 0; right: 0; z-index: 40;
    display: grid; grid-template-columns: repeat(4, 1fr);
    background: rgba(17, 17, 17, 0.96); backdrop-filter: blur(12px);
    border-top: 1px solid var(--sidebar-border);
    padding: 0.35rem 0.4rem calc(0.45rem + env(safe-area-inset-bottom));
  }
  .mob-item {
    display: flex; flex-direction: column; align-items: center; gap: 0.15rem;
    padding: 0.35rem; border-radius: 10px; font-size: 0.72rem;
    color: var(--sidebar-dim); font-weight: 500;
  }
  .mob-item.active { color: #ffffff; font-weight: 650; }
}
@media (max-width: 560px) {
  .kpi-grid { grid-template-columns: 1fr; }
  .main-area { padding-inline: 0.75rem; }
  .card, .swimlane-card { padding: 16px; }
  .bento-grid { gap: 12px; margin-bottom: 12px; }
  .topbar { align-items: flex-start; }
  .day-switcher { max-width: 100%; }
}
"#;

#[derive(Debug, Default, Deserialize)]
pub struct DashboardQuery {
    #[serde(default)]
    pub day: Option<String>,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub include_sleep_listens: Option<bool>,
    #[serde(default)]
    pub partial: Option<String>,
}

/// `GET /static/htmx.min.js` & `GET /assets/htmx.min.js` — serves vendored htmx.
pub async fn htmx_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        HTMX_JS,
    )
}

/// `GET /assets/uPlot.iife.min.js` — serves vendored uPlot bundle.
pub async fn uplot_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        UPLOT_JS,
    )
}

/// `GET /assets/uPlot.min.css` — serves vendored uPlot stylesheet.
pub async fn uplot_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        UPLOT_CSS,
    )
}

/// `GET /` — Calm Oura-style server-rendered hub overview, timeline, system health, and settings.
pub async fn index(
    State(pool): State<SqlitePool>,
    Query(query): Query<DashboardQuery>,
) -> Result<Html<String>, Response> {
    let event_filter = EventQuery {
        source: query.source.clone(),
        device: query.device.clone(),
        limit: query.limit,
        ..Default::default()
    };
    let has_event_filter = event_filter.clean_source().is_some()
        || event_filter.clean_device().is_some()
        || query.limit.is_some();
    let active_tab = match query.tab.as_deref().map(str::trim) {
        Some("timeline" | "health" | "settings") => query.tab.as_deref().unwrap_or("overview"),
        Some("overview") => "overview",
        _ if has_event_filter => "timeline",
        _ => "overview",
    };

    let preview_or_full_filter = if active_tab == "timeline" {
        event_filter.clone()
    } else if active_tab == "overview" {
        EventQuery {
            limit: Some(5),
            ..Default::default()
        }
    } else {
        EventQuery {
            limit: Some(1),
            ..Default::default()
        }
    };

    let cov_q = CoverageQuery {
        limit: Some(12),
        ..Default::default()
    };

    let include_sleep_listens = query.include_sleep_listens.unwrap_or(false);

    let (
        insights,
        devices_list,
        rich,
        steps_summary,
        connectors,
        coverage,
        events,
        sources,
    ) = tokio::try_join!(
        queries::get_day_insights_opts(&pool, query.day.as_deref(), include_sleep_listens),
        queries::list_device_views(&pool),
        queries::get_hub_rich_overview(&pool),
        queries::get_steps_summary(&pool),
        queries::list_connectors(&pool),
        queries::list_coverage(&pool, &cov_q),
        queries::list_events(&pool, &preview_or_full_filter),
        queries::list_distinct_sources(&pool),
    )
    .map_err(internal_err)?;

    let doom_q = DoomscrollQuery {
        from_utc_ms: Some(insights.day_start_utc_ms),
        to_utc_ms: Some(insights.day_end_utc_ms),
        ..Default::default()
    };
    let (music_summary, (doom_cfg, doom_sessions), cross_analytics) = tokio::try_join!(
        queries::get_music_summary_opts(&pool, &insights.sleep_summary.nights, include_sleep_listens),
        async {
            doomscroll::detect_doomscroll_sessions(&pool, &doom_q)
                .await
                .map_err(|e| sqlx::Error::Protocol(e.to_string()))
        },
        analytics::compute_cross_signal_analytics_with_sleep_opts(
            &pool,
            query.day.as_deref(),
            14,
            &insights.sleep_summary,
            include_sleep_listens,
        ),
    )
    .map_err(internal_err)?;
    let timeline_items = queries::build_timeline_items(&events);

    let tab_title = match active_tab {
        "timeline" => "Timeline & Events",
        "health" => "System & Sync Health",
        "settings" => "Settings & Devices",
        _ => "Daily Overview",
    };

    let main_inner = html! {
        @if insights.is_today && active_tab != "settings" {
            div id="live-poller"
                style="display:none;"
                hx-get=(format!("/?tab={active_tab}&day={}&include_sleep_listens={include_sleep_listens}&partial=1", insights.day))
                hx-trigger="every 15s"
                hx-target="#main-content"
                hx-swap="innerHTML" {}
        }
        (render_topbar(tab_title, active_tab, &insights))

        @match active_tab {
            "timeline" => (render_timeline_tab(&sources, &devices_list, &event_filter, &timeline_items, events.len())),
            "health" => (render_health_tab(&insights, &coverage, &rich, &connectors, &devices_list)),
            "settings" => (render_settings_tab(&doom_cfg, &doom_sessions, &devices_list)),
            _ => (render_overview_tab(&insights, &cross_analytics, &steps_summary, &insights.sleep_summary, &music_summary, &connectors, &doom_cfg, &doom_sessions, &timeline_items)),
        }
    };

    let is_partial = matches!(
        query.partial.as_deref().map(str::trim),
        Some("1" | "true")
    );
    if is_partial {
        let frag = html! {
            (main_inner)
            (render_sidebar_devices(&devices_list, true))
        };
        return Ok(Html(frag.into_string()));
    }

    let page = html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (PROJECT_NAME) " — " (tab_title) }
                style { (maud::PreEscaped(BASE_CSS)) }
                link rel="stylesheet" href="/assets/uPlot.min.css";
                script src="/static/htmx.min.js" {}
                script src="/assets/uPlot.iife.min.js" {}
            }
            body {
                div class="app-layout" {
                    (render_sidebar(active_tab, &insights, &devices_list, events.len()))
                    main id="main-content" class="main-area" {
                        (main_inner)
                    }
                }
                (render_mobile_nav(active_tab, &insights.day))
                script { (maud::PreEscaped(LIVE_REFRESH_JS)) }
            }
        }
    };

    Ok(Html(page.into_string()))
}

const LIVE_REFRESH_JS: &str = r#"
(function () {
  function isLiveEnabled() {
    return localStorage.getItem('telemetry_live') !== '0';
  }
  function updateLiveBadge() {
    var btn = document.getElementById('live-toggle');
    if (!btn) return;
    var on = isLiveEnabled();
    btn.setAttribute('data-live', on ? '1' : '0');
    var lbl = btn.querySelector('.live-label');
    if (lbl) lbl.textContent = on ? 'Live · Auto-refresh' : 'Paused · Click to resume';
  }
  window.toggleTelemetryLive = function () {
    localStorage.setItem('telemetry_live', isLiveEnabled() ? '0' : '1');
    updateLiveBadge();
  };
  window.switchTopPanel = function (which, btn) {
    ['laptop', 'phone', 'domains'].forEach(function (k) {
      var el = document.getElementById('top-panel-' + k);
      if (el) el.style.display = (k === which) ? 'block' : 'none';
    });
    if (btn && btn.parentElement) {
      btn.parentElement.querySelectorAll('.seg-btn').forEach(function (b) {
        b.classList.toggle('active', b === btn);
      });
    }
  };
  document.addEventListener('mousemove', function (e) {
    var tip = document.getElementById('swim-tooltip');
    if (!tip) return;
    var target = e.target && e.target.closest ? e.target.closest('[data-tip]') : null;
    if (target) {
      tip.textContent = target.getAttribute('data-tip') || '';
      tip.style.display = 'block';
      tip.style.left = Math.min(window.innerWidth - tip.offsetWidth - 12, e.clientX + 12) + 'px';
      tip.style.top = Math.max(8, e.clientY - 34) + 'px';
    } else {
      tip.style.display = 'none';
    }
  });
  function initSysUPlot() {
    var el = document.getElementById('uplot-sys-chart');
    if (!el || typeof uPlot === 'undefined') return;
    var cpu = [];
    var gpu = [];
    try { cpu = JSON.parse(el.getAttribute('data-cpu') || '[]'); } catch (e) {}
    try { gpu = JSON.parse(el.getAttribute('data-gpu') || '[]'); } catch (e) {}
    var len = Math.max(cpu.length, gpu.length);
    if (len < 2) {
      el.innerHTML = '<div class="muted-note">Collecting system samples...</div>';
      return;
    }
    var xs = [];
    var cSeries = [];
    var gSeries = [];
    for (var i = 0; i < len; i++) {
      xs.push(i);
      cSeries.push(i < cpu.length ? cpu[i] : null);
      gSeries.push(i < gpu.length ? gpu[i] : null);
    }
    var series = [
      { label: 'Bucket' },
      { label: 'CPU %', stroke: '#2563eb', width: 2, fill: 'rgba(37, 99, 235, 0.10)' }
    ];
    var data = [xs, cSeries];
    if (gpu.length > 0) {
      series.push({ label: 'GPU %', stroke: '#111111', width: 2, fill: 'rgba(17, 17, 17, 0.06)' });
      data.push(gSeries);
    }
    el.innerHTML = '';
    if (window._sysUPlot) { try { window._sysUPlot.destroy(); } catch (e) {} }
    window._sysUPlot = new uPlot({
      width: Math.max(280, el.clientWidth || 460),
      height: 136,
      legend: { show: false },
      scales: { x: { time: false }, y: { range: [0, 100] } },
      axes: [
        { show: false },
        { stroke: '#71717a', grid: { stroke: '#e4e4e7', width: 1 }, values: function (u, vals) { return vals.map(function (v) { return v + '%'; }); } }
      ],
      series: series
    }, data, el);
  }
  document.addEventListener('DOMContentLoaded', function () { updateLiveBadge(); initSysUPlot(); });
  document.body.addEventListener('htmx:beforeRequest', function (evt) {
    if (evt.detail && evt.detail.elt && evt.detail.elt.id === 'live-poller') {
      var activeEl = document.activeElement;
      var editing = activeEl && /^(INPUT|SELECT|TEXTAREA)$/.test(activeEl.tagName);
      var openDrawer = !!document.querySelector('details[open]');
      if (!isLiveEnabled() || document.hidden || editing || openDrawer) {
        evt.preventDefault();
      }
    }
  });
  document.body.addEventListener('htmx:afterSwap', function () {
    updateLiveBadge();
    initSysUPlot();
    var params = new URLSearchParams(window.location.search);
    var tab = params.get('tab') || 'overview';
    document.querySelectorAll('.nav-link[data-tab], .mob-item[data-tab]').forEach(function (el) {
      el.classList.toggle('active', el.getAttribute('data-tab') === tab);
    });
  });
})();
"#;

/// `GET /partials/events` — htmx fragment returning just the filtered timeline list.
pub async fn events_partial(
    State(pool): State<SqlitePool>,
    Query(filter): Query<EventQuery>,
) -> Result<Html<String>, Response> {
    let events = queries::list_events(&pool, &filter)
        .await
        .map_err(internal_err)?;
    let timeline_items = queries::build_timeline_items(&events);
    Ok(Html(
        render_timeline_list(&timeline_items, events.len()).into_string(),
    ))
}

#[derive(Debug, Deserialize)]
pub struct SleepOverrideForm {
    pub block_key: String,
    pub decision: String,
    #[serde(default)]
    pub day: Option<String>,
    #[serde(default)]
    pub tab: Option<String>,
}

/// `POST /sleep/override` — saves `"Were you asleep? Yes / No"` answer in `sleep_overrides`.
pub async fn update_sleep_override(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
    Form(form): Form<SleepOverrideForm>,
) -> Result<Redirect, Response> {
    verify_same_origin(&headers)?;
    let key = form.block_key.trim();
    if !(key.starts_with("idle:") || key.starts_with("off:")) {
        return Err((StatusCode::BAD_REQUEST, "invalid sleep block key").into_response());
    }
    let decision = match form.decision.trim().to_ascii_lowercase().as_str() {
        "confirmed" | "yes" => SleepOverrideDecision::Confirmed,
        "rejected" | "no" => SleepOverrideDecision::Rejected,
        _ => return Err((StatusCode::BAD_REQUEST, "decision must be confirmed or rejected").into_response()),
    };
    sleep::set_sleep_override(&pool, key, decision, None, None)
        .await
        .map_err(internal_err)?;

    let tab = match form.tab.as_deref().map(str::trim) {
        Some("timeline" | "health" | "settings" | "overview") => form.tab.as_deref().unwrap_or("overview"),
        _ => "overview",
    };
    let dest = match form.day.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => format!("/?tab={tab}&day={d}"),
        None => format!("/?tab={tab}"),
    };
    Ok(Redirect::to(&dest))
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
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                format!("invalid doomscroll settings: {e}"),
            )
                .into_response()
        })?;
    Ok(Redirect::to("/?tab=settings"))
}

fn render_sidebar_devices(devices: &[DeviceView], oob: bool) -> Markup {
    let now_ms = devices::now_utc_ms();
    html! {
        div id="sidebar-devices" class="side-devices" hx-swap-oob=[if oob { Some("true") } else { None }] {
            @for d in devices {
                @let fresh = d.last_seen_utc_ms.is_some_and(|t| now_ms - t < 30 * 60_000);
                div class="side-dev" {
                    span {
                        span class=(if !d.revoked && fresh { "dot" } else { "dot dot-warn" }) {}
                        strong style="color:var(--text);font-weight:600;" { (d.name) }
                    }
                    span style="color:var(--text-muted);" {
                        @if let Some(seen) = d.last_seen_utc_ms {
                            (format_relative_age(now_ms, seen))
                        } @else {
                            "waiting"
                        }
                    }
                }
            }
        }
    }
}

fn render_sidebar(
    active_tab: &str,
    insights: &DayInsights,
    devices: &[DeviceView],
    events_count: usize,
) -> Markup {
    let tab_href = |t: &str| format!("/?tab={t}&day={}", insights.day);
    let tab_partial = |t: &str| format!("/?tab={t}&day={}&partial=1", insights.day);
    let nav_items = [
        ("overview", "Overview", String::new()),
        ("timeline", "Timeline", format!("{events_count}")),
        ("health", "Health & Sync", format!("{} dev", devices.len())),
        ("settings", "Settings", String::new()),
    ];

    html! {
        aside class="sidebar" {
            div {
                div class="brand" {
                    span class="brand-ring" aria-hidden="true" {}
                    div {
                        h1 { (PROJECT_NAME) }
                        div class="brand-sub" { "Tailscale Personal Hub" }
                    }
                }
                button id="live-toggle" type="button" class="live-pill-btn"
                    onclick="window.toggleTelemetryLive()" {
                    span style="display:flex;align-items:center;" {
                        span class="dot" {}
                        span class="live-label" { "Live · Auto-refresh" }
                    }
                }
                nav class="nav-group" aria-label="Primary navigation" {
                    @for (key, label, badge) in &nav_items {
                        a class=(if active_tab == *key { "nav-link active" } else { "nav-link" })
                          data-tab=(*key)
                          href=(tab_href(key))
                          hx-get=(tab_partial(key))
                          hx-target="#main-content"
                          hx-swap="innerHTML"
                          hx-push-url=(tab_href(key)) {
                            span style="display:flex;align-items:center;gap:0.55rem;" {
                                (crate::icons::icon(key, "nav-ico"))
                                (label)
                            }
                            @if !badge.is_empty() {
                                span class="nav-badge" { (badge) }
                            }
                        }
                    }
                }
                div style="margin-top:0.95rem;" {
                    div style="font-size:0.68rem;text-transform:uppercase;letter-spacing:0.08em;color:var(--sidebar-dim);margin-bottom:0.35rem;font-weight:700;" { "Device Filter" }
                    div class="device-filter-bar" {
                        a class="df-btn active" href=(format!("/?tab=overview&day={}", insights.day))
                          hx-get=(format!("/?tab=overview&day={}&partial=1", insights.day))
                          hx-target="#main-content" hx-swap="innerHTML" { "All" }
                        a class="df-btn" href=(format!("/?tab=timeline&source=laptop&day={}", insights.day))
                          hx-get=(format!("/?tab=timeline&source=laptop&day={}&partial=1", insights.day))
                          hx-target="#main-content" hx-swap="innerHTML" { "Laptop" }
                        a class="df-btn" href=(format!("/?tab=timeline&source=phone&day={}", insights.day))
                          hx-get=(format!("/?tab=timeline&source=phone&day={}&partial=1", insights.day))
                          hx-target="#main-content" hx-swap="innerHTML" { "Mobile" }
                    }
                }
            }

            div class="sidebar-foot" {
                (render_sidebar_devices(devices, false))
            }
        }
    }
}

fn render_mobile_nav(active_tab: &str, day: &str) -> Markup {
    let items = [
        ("overview", "Overview"),
        ("timeline", "Timeline"),
        ("health", "Health"),
        ("settings", "Settings"),
    ];
    html! {
        nav class="mobile-nav" aria-label="Mobile navigation" {
            @for (key, label) in items {
                a class=(if active_tab == key { "mob-item active" } else { "mob-item" })
                  data-tab=(key)
                  href=(format!("/?tab={key}&day={day}"))
                  hx-get=(format!("/?tab={key}&day={day}&partial=1"))
                  hx-target="#main-content"
                  hx-swap="innerHTML"
                  hx-push-url=(format!("/?tab={key}&day={day}")) {
                    span { (label) }
                }
            }
        }
    }
}

fn render_topbar(title: &str, active_tab: &str, insights: &DayInsights) -> Markup {
    let prev_url = format!("/?tab={active_tab}&day={}", insights.prev_day);
    let prev_partial = format!("/?tab={active_tab}&day={}&partial=1", insights.prev_day);
    let next_url = format!("/?tab={active_tab}&day={}", insights.next_day);
    let next_partial = format!("/?tab={active_tab}&day={}&partial=1", insights.next_day);
    let today_url = format!("/?tab={active_tab}");
    let today_partial = format!("/?tab={active_tab}&partial=1");
    html! {
        header class="topbar" {
            h2 class="page-title" { (title) }
            div class="day-switcher" {
                a class="day-btn" href=(prev_url) hx-get=(prev_partial) hx-target="#main-content" hx-swap="innerHTML" hx-push-url=(prev_url) aria-label="Previous day" { "‹" }
                form class="day-date-form" method="get" action="/" {
                    input type="hidden" name="tab" value=(active_tab);
                    input type="date" name="day" value=(insights.day) onchange="this.form.submit()";
                }
                @if !insights.is_today {
                    a class="day-btn" href=(next_url) hx-get=(next_partial) hx-target="#main-content" hx-swap="innerHTML" hx-push-url=(next_url) aria-label="Next day" { "›" }
                    a class="day-btn" href=(today_url) hx-get=(today_partial) hx-target="#main-content" hx-swap="innerHTML" hx-push-url=(today_url) { "Today" }
                } @else {
                    span class="day-btn" style="opacity:0.35;pointer-events:none;" { "›" }
                }
            }
        }
    }
}

fn render_overview_tab(
    insights: &DayInsights,
    cross_analytics: &AnalyticsSummaryResponse,
    steps: &StepsSummary,
    sleep: &SleepSummaryResponse,
    music: &MusicSummary,
    connectors: &[ConnectorView],
    doom_cfg: &DoomscrollConfig,
    doom_sessions: &[DoomscrollSession],
    timeline_items: &[TimelineItem],
) -> Markup {
    let total_doom_secs: i64 = doom_sessions.iter().map(|s| s.active_duration_secs).sum();
    let narrative = charts::build_daily_narrative(insights, doom_sessions.len(), total_doom_secs);

    let trend_labels: Vec<String> = insights.trends_7d.iter().map(|t| t.short_label.clone()).collect();
    let focus_series: Vec<i64> = insights.trends_7d.iter().map(|t| t.laptop_focus_secs / 60).collect();
    let phone_series: Vec<i64> = insights.trends_7d.iter().map(|t| t.phone_screen_secs / 60).collect();
    let steps_series: Vec<i64> = insights.trends_7d.iter().map(|t| t.steps).collect();

    let day_sleep = if insights.sleep_secs > 0 {
        insights.sleep_secs
    } else if insights.is_today {
        sleep.nights.first().map(|n| n.duration_secs).unwrap_or(0)
    } else {
        0
    };
    let day_steps = if insights.steps_day > 0 {
        insights.steps_day
    } else if insights.is_today {
        steps.steps_today
    } else {
        0
    };

    let cat_pairs: Vec<(String, i64)> = insights
        .laptop_categories
        .iter()
        .map(|c| (c.category.clone(), c.duration_secs))
        .collect();

    let total_screen_secs = insights.laptop_focus_secs + insights.phone_screen_secs;
    let laptop_share_pct = if total_screen_secs > 0 {
        ((insights.laptop_focus_secs as f64 / total_screen_secs as f64) * 100.0).round() as i64
    } else {
        0
    };
    let phone_share_pct = 100 - laptop_share_pct;
    let focus_score = cross_analytics.focus_input_ratio_pct.unwrap_or(0);

    html! {
        @let pending_idle: Vec<&IdleSuspectedBlock> = sleep
            .idle_suspected
            .iter()
            .filter(|b| b.status == "pending")
            .collect();
        @if !pending_idle.is_empty() {
            (render_idle_suspected_card(&pending_idle, &insights.day, "overview", "Idle-Screen Check", true))
        }

        // 1. Top Bento Row: Wide Activity Timeline (8 cols) + Total Screen Time & Focus Score (4 cols)
        div class="bento-grid" {
            div class="col-8" {
                (charts::render_24h_swimlane(insights, &doom_cfg.packages))
            }
            article class="card col-4 kpi-card" style="justify-content:space-between;" {
                div {
                    div class="kpi-top" {
                        span class="bento-eyebrow" { "Total Screen & Focus" }
                        @if focus_score > 0 {
                            span class="pill pill-accent" { "Input " (focus_score) "%" }
                        } @else {
                            span class="pill" { (insights.day) }
                        }
                    }
                    div class="bento-stat-num" style="margin-top:0.45rem;" {
                        (format_duration(total_screen_secs * 1000))
                    }
                    div class="split-bar" title=(format!("Laptop {laptop_share_pct}% · Mobile {phone_share_pct}%")) {
                        div class="split-laptop" style=(format!("width:{laptop_share_pct}%")) {}
                        div class="split-mobile" style=(format!("width:{phone_share_pct}%")) {}
                    }
                    div class="kpi-sub" style="display:flex;justify-content:space-between;" {
                        span { "Laptop " (format_duration(insights.laptop_focus_secs * 1000)) }
                        span { "Mobile " (format_duration(insights.phone_screen_secs * 1000)) }
                    }
                }
                p class="muted-note" style="margin:0.65rem 0 0;font-size:0.8rem;line-height:1.45;color:var(--text-dim);" {
                    (narrative)
                }
            }
        }

        // 2. Daily metrics: laptop, mobile, pickups, and rest/movement
        div class="bento-grid" {
            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Focus & Deep Work" }
                    span class="pill pill-accent" { (cross_analytics.deep_focus_blocks) " deep blocks" }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (format_duration(insights.laptop_focus_secs * 1000)) }
                    (charts::render_7d_bars_svg(&focus_series, &trend_labels, "#2563eb", "#dbeafe"))
                }
                div class="kpi-sub" {
                    "Active input " (format_duration(insights.laptop_input_secs * 1000))
                    " · "
                    @if let Some(app) = &cross_analytics.longest_focus_app {
                        "Longest block: " (app)
                    } @else {
                        "Focus activity for the selected day"
                    }
                }
            }

            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Mobile Screen" }
                    span class="pill" { "7-day trend" }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (format_duration(insights.phone_screen_secs * 1000)) }
                    (charts::render_7d_bars_svg(&phone_series, &trend_labels, "#64748b", "#e4e4e7"))
                }
                div class="kpi-sub" {
                    "Secondary device · 7-day trend"
                }
            }

            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Pickups & Alerts" }
                    @if doom_sessions.is_empty() {
                        span class="pill pill-accent" { "Calm" }
                    } @else {
                        span class="pill pill-amber" { (doom_sessions.len()) " doomscroll" }
                    }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (cross_analytics.phone_unlocks_day) }
                }
                div class="kpi-sub" {
                    (insights.phone_notifications) " alerts"
                    @if let Some((top_n_app, top_n_cnt)) = insights.phone_notif_apps.first() {
                        " · top " (top_n_app) " (" (top_n_cnt) ")"
                    }
                }
                div class="kpi-sub" {
                    "Doomscroll "
                    @if doom_sessions.is_empty() { "0m" } @else { (format_duration(total_doom_secs * 1000)) }
                    " · "
                    a href=(format!("/?tab=settings&day={}", insights.day)) { "Rules" }
                }
            }

            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Rest & Movement" }
                    @if let Some((_, _, chg, conf)) = &insights.sleep_window {
                        span class="pill" { (conf) (if *chg { " · ⚡" } else { "" }) }
                    } @else {
                        span class="pill" { "Daily" }
                    }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (day_steps) }
                    (charts::render_7d_bars_svg(&steps_series, &trend_labels, "#2563eb", "#dbeafe"))
                }
                div class="kpi-sub" {
                    "Steps today · 7-day " (steps.steps_last_7d)
                    @if let Some(origin) = &insights.steps_origin {
                        " · " (origin)
                    }
                }
                div class="kpi-sub" {
                    "Sleep "
                    @if day_sleep > 0 { (format_duration(day_sleep * 1000)) } @else { "—" }
                    @if sleep.avg_sleep_secs > 0 {
                        " · 7d avg " (format_duration(sleep.avg_sleep_secs * 1000))
                    } @else {
                        " · no recent baseline"
                    }
                }
            }
        }

        // 3. Top Used Apps & Domains + Laptop Focus Share
        div class="bento-grid" {
            section class="card col-4" {
                div class="section-head" {
                    span class="section-title" { "Laptop Focus Share" }
                    span class="pill" { (insights.laptop_categories.len()) " categories" }
                }
                (charts::render_category_donut(
                    &cat_pairs,
                    &format_duration(insights.laptop_focus_secs * 1000),
                    "laptop"
                ))
            }

            section class="card col-4" {
                div class="section-head" {
                    span class="section-title" { "Top Used Apps" }
                    div class="seg-tabs" {
                        button type="button" class="seg-btn active" onclick="window.switchTopPanel('laptop', this)" { "Laptop" }
                        button type="button" class="seg-btn" onclick="window.switchTopPanel('phone', this)" { "Phone" }
                        @if !insights.browser_domains.is_empty() {
                            button type="button" class="seg-btn" onclick="window.switchTopPanel('domains', this)" { "Domains" }
                        }
                    }
                }
                div id="top-panel-laptop" {
                    (render_app_bars(&insights.laptop_top_apps, "#2563eb"))
                }
                div id="top-panel-phone" style="display:none;" {
                    (render_app_bars(&insights.phone_top_apps, "#93c5fd"))
                }
                @if !insights.browser_domains.is_empty() {
                    div id="top-panel-domains" style="display:none;" {
                        (render_app_bars(&insights.browser_domains, "#2563eb"))
                    }
                }
            }
            (render_music_summary(insights, music, connectors))
        }

        // 4. Cross-Signal Analytics & 14-Day Personal Baselines
        (render_analytics_panel(cross_analytics))

        @if insights.code_activity.is_some() || insights.health_summary.is_some() {
            div class="two-col" {
                @if insights.code_activity.is_some() || insights.health_summary.is_some() {
                    section class="card" {
                        div class="section-head" {
                            span class="section-title" { "Code & Health Summary" }
                            span class="pill pill-accent" { "Connectors" }
                        }
                        @if let Some(ca) = &insights.code_activity {
                            div class="doom-session" {
                                strong { "GitHub" }
                                div class="cov-meta" {
                                    (ca.commits) " commits · " (ca.prs_opened) " PRs opened · "
                                    (ca.prs_merged) " merged · " (ca.repos_count) " repos"
                                }
                            }
                        }
                        @if let Some(hs) = &insights.health_summary {
                            div class="doom-session" {
                                strong { "Health Connect" }
                                div class="cov-meta" {
                                    @if let Some(d) = hs.distance_m { (format!("{:.2} km ", d / 1000.0)) }
                                    @if let Some(k) = hs.active_kcal { (format!("· {k:.0} kcal ")) }
                                    @if let Some(m) = hs.exercise_mins {
                                        (format!("· {m}m {}", hs.exercise_type.as_deref().unwrap_or("workout")))
                                    }
                                    @if let Some(sm) = hs.hc_sleep_mins {
                                        (format!("· sleep {}h {}m", sm / 60, sm % 60))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 5. Compact Recent Activity preview (keeps Overview scannable while linking to Timeline tab)
        section class="card" {
            div class="section-head" {
                span class="section-title" { "Recent Activity" }
                a class="pill pill-sky" href=(format!("/?tab=timeline&day={}", insights.day)) { "Open full timeline →" }
            }
            @let preview: Vec<&TimelineItem> = timeline_items.iter().take(5).collect();
            @if preview.is_empty() {
                div class="muted-note" { "No recent timeline events recorded yet." }
            } @else {
                div class="event-list" {
                    @for item in preview {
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
}

fn render_analytics_panel(an: &AnalyticsSummaryResponse) -> Markup {
    html! {
        div class="two-col" {
            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Cross-Signal Patterns" }
                    span class="pill pill-accent" { (an.window_days) "d window" }
                }
                @if an.insights.is_empty() {
                    div class="muted-note" { "Collecting more focus, screen, and sleep signals to unlock cross-signal patterns." }
                } @else {
                    div class="app-bars" {
                        @for item in &an.insights {
                            @let pill_cls = match item.tone.as_str() {
                                "positive" => "pill pill-accent",
                                "warn" => "pill pill-amber",
                                _ => "pill",
                            };
                            div class="doom-session" {
                                div style="display:flex;justify-content:space-between;align-items:center;gap:0.5rem;" {
                                    strong { (item.headline) }
                                    span class=(pill_cls) { (item.tone) }
                                }
                                div class="cov-meta" { (item.detail) }
                            }
                        }
                    }
                }
            }

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Today vs " (an.window_days) "-Day Baseline" }
                    @if let Some(ratio) = an.focus_input_ratio_pct {
                        span class="pill pill-sky" { (ratio) "% active laptop input" }
                    } @else {
                        span class="pill" { (an.phone_unlocks_day) " pickups" }
                    }
                }
                div class="app-bars" {
                    @for b in &an.baselines {
                        @let today_lbl = if b.unit == "secs" { format_duration(b.today_value * 1000) } else { b.today_value.to_string() };
                        @let base_lbl = if b.baseline_avg <= 0 {
                            "building baseline".to_owned()
                        } else if b.unit == "secs" {
                            format!("avg {}", format_duration(b.baseline_avg * 1000))
                        } else {
                            format!("avg {} ({}d)", b.baseline_avg, b.sample_days)
                        };
                        div class="doom-session" style="display:flex;justify-content:space-between;align-items:center;gap:0.6rem;" {
                            div {
                                strong { (b.label) }
                                div class="cov-meta" { (today_lbl) " · " (base_lbl) }
                            }
                            @if let Some(d) = b.delta_pct {
                                @let cls = if d > 0 { "pill pill-accent" } else if d < 0 { "pill pill-amber" } else { "pill" };
                                span class=(cls) { (if d > 0 { "+" } else { "" }) (d) "%" }
                            } @else {
                                span class="pill" { "—" }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_app_bars(apps: &[AppDuration], accent: &str) -> Markup {
    let max_secs = apps.iter().map(|a| a.duration_secs).max().unwrap_or(1).max(1);
    html! {
        @if apps.is_empty() {
            div class="muted-note" { "None recorded yet" }
        } @else {
            div class="app-bars" {
                @for app in apps.iter().take(5) {
                    @let pct = ((app.duration_secs as f64 / max_secs as f64) * 100.0).clamp(4.0, 100.0);
                    div class="app-bar-row" {
                        div class="app-bar-head" {
                            span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;max-width:145px;" { (app.name) }
                            span style="color:var(--text-dim);" { (format_duration(app.duration_secs * 1000)) }
                        }
                        div class="app-bar-track" {
                            div class="app-bar-fill" style=(format!("width:{pct:.1}%;background:{accent};")) {}
                        }
                    }
                }
            }
        }
    }
}

fn render_timeline_tab(
    sources: &[String],
    devices: &[DeviceView],
    filter: &EventQuery,
    timeline_items: &[TimelineItem],
    raw_count: usize,
) -> Markup {
    let selected_source = filter.clean_source().unwrap_or("");
    let selected_device = filter.clean_device().unwrap_or("");
    let selected_limit = filter.clamped_limit();

    html! {
        form class="filters-card"
            hx-get="/partials/events"
            hx-target="#events-list"
            hx-trigger="change, submit"
        {
            label {
                "Source"
                select name="source" {
                    option value="" selected[selected_source.is_empty()] { "All sources" }
                    @for src in sources {
                        option value=(src) selected[selected_source == src] { (src) }
                    }
                }
            }

            label {
                "Device"
                select name="device" {
                    option value="" selected[selected_device.is_empty()] { "All devices" }
                    @for dev in devices {
                        option value=(dev.name) selected[selected_device == dev.name || selected_device == dev.id] {
                            (dev.name) " (" (dev.kind) ")"
                        }
                    }
                }
            }

            label {
                "Limit"
                select name="limit" {
                    @for opt in [50_i64, 100, 200, 500] {
                        option value=(opt) selected[selected_limit == opt] { (opt) }
                    }
                }
            }

            button type="submit" { "Refresh" }
        }

        div id="events-list" {
            (render_timeline_list(timeline_items, raw_count))
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
struct BackupMarker {
    timestamp_utc_ms: i64,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    verified: bool,
}

fn backup_marker_path() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("TELEMETRY_BACKUP_MARKER") {
        if !p.is_empty() {
            return Some(std::path::PathBuf::from(p));
        }
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return Some(
            std::path::PathBuf::from(local)
                .join("PersonalTelemetryHub")
                .join("last-backup-ok.json"),
        );
    }
    None
}

fn parse_backup_marker_str(raw: &str) -> Option<BackupMarker> {
    serde_json::from_str::<BackupMarker>(raw.trim()).ok()
}

fn load_backup_marker() -> Option<BackupMarker> {
    let path = backup_marker_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    parse_backup_marker_str(&raw)
}

fn render_backup_status(marker: Option<&BackupMarker>, now_ms: i64) -> Markup {
    const STALE_AFTER_MS: i64 = 36 * 3_600_000;
    html! {
        div class="doom-session" {
            div style="display:flex;justify-content:space-between;align-items:center;" {
                strong { "Last backup" }
                @if let Some(m) = marker {
                    @let fresh = now_ms.saturating_sub(m.timestamp_utc_ms) <= STALE_AFTER_MS;
                    span class=(if fresh { "pill pill-accent" } else { "pill pill-amber" }) {
                        (format_relative_age(now_ms, m.timestamp_utc_ms))
                    }
                } @else {
                    span class="pill pill-amber" { "no marker" }
                }
            }
            @if let Some(m) = marker {
                div class="cov-meta" {
                    "mode " (m.mode.as_deref().unwrap_or("daily"))
                    @if m.verified { " · verified" }
                }
            } @else {
                div class="cov-meta" { "Run backup-windows.ps1 to record last-backup-ok.json" }
            }
        }
    }
}

fn render_health_tab(
    insights: &DayInsights,
    coverage: &[CoverageView],
    rich: &HubRichOverview,
    connectors: &[ConnectorView],
    devices: &[DeviceView],
) -> Markup {
    let now_ms = devices::now_utc_ms();
    html! {
        div class="two-col" {
            (render_coverage_summary(coverage))

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Laptop Telemetry & Overhead" }
                    div style="display:flex;gap:0.35rem;flex-wrap:wrap;" {
                        @if insights.laptop_docked == Some(true) {
                            span class="pill pill-accent" { "Docked" }
                        }
                        @if let Some((gpct, gtemp)) = insights.gpu_latest {
                            span class="pill pill-neutral" {
                                (format!("GPU {gpct:.0}%"))
                                @if let Some(gt) = gtemp { (format!(" · {gt:.0}°C")) }
                            }
                        }
                        @if let Some(t) = insights.temp_latest_c {
                            span class="pill pill-sky" { (format!("{t:.0}°C")) }
                        }
                    }
                }
                div id="uplot-sys-chart"
                    style="width:100%;min-height:132px;"
                    data-cpu=(serde_json::to_string(&insights.cpu_sparkline).unwrap_or_else(|_| "[]".to_owned()))
                    data-gpu=(serde_json::to_string(&insights.gpu_sparkline).unwrap_or_else(|_| "[]".to_owned())) {}
                div class="swim-legend" style="margin-top:0.35rem;" {
                    span class="leg-item" { span class="legend-dot" style="background:#2563eb" {} "CPU %" }
                    @if !insights.gpu_sparkline.is_empty() {
                        span class="leg-item" { span class="legend-dot" style="background:#111111" {} "GPU %" }
                    }
                }
                div class="cov-meta" style="margin-top:0.55rem;" {
                    @if let Some((used, tot)) = insights.ram_latest_mb {
                        "RAM " (format!("{:.1}/{:.1} GB", used / 1024.0, tot / 1024.0))
                    }
                    @if let Some(df) = rich.laptop_disk_free_pct {
                        " · Disk free " (format!("{df:.0}%"))
                    }
                    @if let (Some(rx), Some(tx)) = (rich.laptop_net_rx_kb_s, rich.laptop_net_tx_kb_s) {
                        " · " (format_net_rate(rx, tx))
                    }
                }
                div class="cov-meta" {
                    @if let (Some(ac), Some(ar)) = (insights.agent_cpu_latest_pct, insights.agent_ram_latest_mb) {
                        "Agent overhead: CPU " (format!("{ac:.2}%")) " · RAM " (format!("{ar:.1} MB"))
                    } @else {
                        "Agent telemetry active"
                    }
                }
                @if !insights.top_processes.is_empty() {
                    div style="margin-top:0.65rem;" {
                        div class="kpi-top" style="margin-bottom:0.35rem;" { "Latest top processes" }
                        @for (name, cpu, ram) in &insights.top_processes {
                            div class="legend-row" {
                                span class="legend-left" { (name) }
                                span class="legend-right" { (format!("{cpu:.1}% CPU · {ram:.0} MB")) }
                            }
                        }
                    }
                }
            }
        }

        div class="two-col" {
            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Sync & Device Status" }
                    span class="pill" { (devices.len()) " registered" }
                }
                @for d in devices {
                    @let fresh = d.last_seen_utc_ms.is_some_and(|t| now_ms - t < 30 * 60_000);
                    div class="doom-session" {
                        div style="display:flex;justify-content:space-between;align-items:center;" {
                            strong { (d.name) " (" (d.kind) ")" }
                            span class=(if !d.revoked && fresh { "pill pill-accent" } else { "pill pill-amber" }) {
                                @if d.revoked { "revoked" } @else if let Some(seen) = d.last_seen_utc_ms { (format_relative_age(now_ms, seen)) } @else { "never seen" }
                            }
                        }
                        div class="cov-meta" { "prefix " (d.token_prefix) " · seq " (d.last_seq) }
                    }
                }
                (render_backup_status(load_backup_marker().as_ref(), now_ms))
            }

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Pull Connectors" }
                    span class="pill pill-neutral" { (connectors.len()) " active" }
                }
                @if connectors.is_empty() {
                    div class="muted-note" { "No external pull connectors active." }
                } @else {
                    @for c in connectors {
                        div class="doom-session" {
                            div style="display:flex;justify-content:space-between;" {
                                strong { (c.connector) }
                                @if let Some(err) = &c.last_error {
                                    span class="pill pill-coral" { (err) }
                                } @else if c.backfill_done {
                                    span class="pill pill-accent" { "Synced" }
                                } @else {
                                    span class="pill pill-sky" { "Backfilling" }
                                }
                            }
                            @if let Some(ok) = c.last_success_utc_ms {
                                div class="cov-meta" { "Last success " (format_relative_age(now_ms, ok)) }
                            }
                        }
                    }
                }
            }
        }

        @if !insights.slowdown_culprits.is_empty() {
            section class="card" style="margin-top:1rem;" {
                div class="section-head" {
                    span class="section-title" { "Slowdown Culprits" }
                    span class="pill pill-amber" { (insights.slowdown_culprits.len()) " spikes" }
                }
                @for c in &insights.slowdown_culprits {
                    div class="doom-session" {
                        div style="display:flex;justify-content:space-between;align-items:center;" {
                            strong { (format_local_time(c.utc_ms, insights.tz_offset_secs)) " · " (c.reason.to_uppercase()) }
                            span class="pill pill-amber" {
                                (format!("CPU {:.0}%", c.cpu_pct))
                                @if let Some(gp) = c.gpu_pct { (format!(" · GPU {gp:.0}%")) }
                            }
                        }
                        @if let Some(proc_name) = &c.top_proc {
                            div class="cov-meta" { "Top process: " (proc_name) }
                        }
                    }
                }
            }
        }

        @let resolved_idle: Vec<&IdleSuspectedBlock> = insights
            .sleep_summary
            .idle_suspected
            .iter()
            .filter(|b| b.status != "pending")
            .collect();
        @if !resolved_idle.is_empty() {
            (render_idle_suspected_card(&resolved_idle, &insights.day, "health", "Idle-Screen Sleep Overrides", false))
        }
    }
}

fn render_idle_suspected_card(
    blocks: &[&IdleSuspectedBlock],
    day: &str,
    tab: &str,
    title: &str,
    highlight_amber: bool,
) -> Markup {
    let border_style = if highlight_amber {
        "margin-bottom:1.1rem;border-color:rgba(246,173,85,0.35);"
    } else {
        "margin-top:0.2rem;"
    };
    html! {
        section class="card" style=(border_style) {
            div class="section-head" {
                span class="section-title" { (title) }
                span class=(if highlight_amber { "pill pill-amber" } else { "pill" }) {
                    (blocks.len()) (if highlight_amber { " flagged" } else { " saved" })
                }
            }
            div class="app-bars" {
                @for blk in blocks {
                    div class="doom-session" style="display:flex;justify-content:space-between;align-items:center;gap:0.8rem;flex-wrap:wrap;" {
                        div {
                            strong { "Were you asleep? · " (blk.app) }
                            " · "
                            (format_local_time(blk.app_start_utc_ms, blk.tz_offset_secs))
                            " → "
                            (format_local_time(blk.end_utc_ms, blk.tz_offset_secs))
                            " (est. sleep from "
                            (format_local_time(blk.start_utc_ms, blk.tz_offset_secs))
                            ")"
                            @if blk.status != "pending" {
                                " "
                                span class=(if blk.status == "confirmed" { "pill pill-accent" } else { "pill" }) {
                                    (blk.status)
                                }
                            }
                        }
                        div style="display:flex;gap:0.45rem;align-items:center;" {
                            @if blk.status != "confirmed" {
                                form method="post" action="/sleep/override" style="margin:0;" {
                                    input type="hidden" name="block_key" value=(blk.block_key);
                                    input type="hidden" name="decision" value="confirmed";
                                    input type="hidden" name="day" value=(day);
                                    input type="hidden" name="tab" value=(tab);
                                    button type="submit" style="background:var(--accent-soft);color:var(--accent);border:1px solid rgba(37,99,235,0.35);" {
                                        "Yes, asleep"
                                    }
                                }
                            }
                            @if blk.status != "rejected" {
                                form method="post" action="/sleep/override" style="margin:0;" {
                                    input type="hidden" name="block_key" value=(blk.block_key);
                                    input type="hidden" name="decision" value="rejected";
                                    input type="hidden" name="day" value=(day);
                                    input type="hidden" name="tab" value=(tab);
                                    button type="submit" style="background:var(--surface-2);color:var(--text-dim);border:1px solid var(--border);" {
                                        "No, awake"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_settings_tab(
    cfg: &DoomscrollConfig,
    sessions: &[DoomscrollSession],
    devices: &[DeviceView],
) -> Markup {
    let pkg_csv = cfg.packages.join(", ");
    html! {
        div class="two-col" {
            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Doomscroll Detection Rules" }
                    span class="pill pill-amber" { (cfg.threshold_mins) "m threshold" }
                }
                p class="muted-note" {
                    "Continuous phone feed stretches (>= threshold, <= 60s app bounce gaps) highlight in Overview and 24h Rhythm."
                }
                @if !sessions.is_empty() {
                    @for s in sessions.iter().take(4) {
                        @let top_pkg = s.packages.first().map(|p| p.package.as_str()).unwrap_or("feed apps");
                        div class="doom-session" {
                            strong { (s.device_name) } " · " (format_duration(s.active_duration_secs * 1000))
                            span style="color:var(--text-muted);" { " (" (top_pkg) ")" }
                        }
                    }
                }
                form class="doom-form" method="post" action="/settings/doomscroll" {
                    label style="flex:1 1 100%;min-width:260px;" {
                        "Feed packages (comma-separated) · optional: " (doomscroll::OPTIONAL_FEED_PACKAGES.join(", "))
                        input type="text" name="packages" value=(pkg_csv) style="width:100%;";
                    }
                    label style="width:120px;" {
                        "Threshold (m)"
                        input type="number" name="threshold_mins" min="1" max="720" value=(cfg.threshold_mins);
                    }
                    button type="submit" { "Save Rules" }
                }
            }

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Privacy & Security Posture" }
                    span class="pill pill-accent" { "Tailscale-only" }
                }
                div class="app-bars" {
                    div class="cov-meta" { "• Allow-listed metadata schemas only — zero window titles, URLs, paths, or keystrokes." }
                    div class="cov-meta" { "• Android notifications use UsageEvents package interruption counts only (no NotificationListenerService)." }
                    div class="cov-meta" { "• Same-origin CSRF validation active on POST /settings/doomscroll." }
                    div class="cov-meta" { "• Active devices: " (devices.len()) " registered with SHA-256 hashed bearer tokens." }
                }
            }
        }

        section class="card" {
            div class="section-head" {
                span class="section-title" { "API & JSON Endpoints" }
                span class="pill" { "Read-only" }
            }
            div style="display:flex;flex-wrap:wrap;gap:0.45rem;" {
                @for ep in ["/v1/events", "/v1/devices", "/v1/coverage", "/v1/doomscroll", "/v1/sleep", "/v1/analytics", "/v1/connectors"] {
                    a class="pill" href=(ep) { (ep) }
                }
            }
        }
    }
}

fn render_coverage_summary(coverage: &[CoverageView]) -> Markup {
    html! {
        section class="card" {
            div class="section-head" {
                span class="section-title" { "Device Coverage" }
                span class="pill" { "Derived from events" }
            }
            @if coverage.is_empty() {
                div class="muted-note" { "No coverage rows computed yet." }
            } @else {
                div class="cov-list" {
                    @for row in coverage.iter().take(6) {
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
                                span style="color:var(--text-muted);" { (row.event_count) " events" }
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
                                @if row.paused_secs > 0 { " · paused " (format_duration(row.paused_secs * 1000)) }
                                @if row.agent_stopped_secs > 0 { " · stopped " (format_duration(row.agent_stopped_secs * 1000)) }
                                @if row.missing_secs > 0 {
                                    " · " span style="color:var(--coral)" { "missing " (format_duration(row.missing_secs * 1000)) }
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
}

fn music_has_asleep_filter_ui(insights: &DayInsights, summary: &MusicSummary) -> bool {
    summary.include_sleep_listens
        || summary.likely_asleep_excluded > 0
        || insights.music_likely_asleep_day > 0
}

fn render_music_summary(
    insights: &DayInsights,
    summary: &MusicSummary,
    connectors: &[ConnectorView],
) -> Markup {
    let lb = connectors.iter().find(|c| c.connector == "listenbrainz");
    if summary.total_listens == 0
        && lb.is_none()
        && !music_has_asleep_filter_ui(insights, summary)
    {
        return html! {
            article class="card col-4 kpi-card" {
                div class="kpi-top" {
                    span { "Music (ListenBrainz)" }
                    span class="pill" { "Off" }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { "0" }
                }
                div class="kpi-sub" { "No ListenBrainz listens imported yet" }
            }
        };
    }

    html! {
        article class="card col-4 kpi-card" {
            div class="kpi-top" {
                span { "Music (ListenBrainz)" }
                @if let Some(c) = lb {
                    @if c.last_error.is_some() {
                        span class="pill pill-amber" { "Error" }
                    } @else if c.backfill_done {
                        span class="pill pill-slate" { "Synced" }
                    } @else {
                        span class="pill pill-sky" { "Backfilling" }
                    }
                }
            }
            div class="kpi-mid" {
                div class="kpi-value" {
                    @if insights.music_listens_day > 0 { (insights.music_listens_day) } @else { (summary.total_listens) }
                }
                @if insights.music_listens_day > 0 && insights.is_today {
                    span style="font-size:0.78rem;color:var(--text-muted);" { "total " (summary.total_listens) }
                }
            }
            div class="kpi-sub" {
                (summary.listens_last_24h) " last 24h · "
                a href="/?tab=timeline&source=listenbrainz" { "Show music timeline" }
                @if music_has_asleep_filter_ui(insights, summary) {
                    " · "
                    @if summary.include_sleep_listens {
                        a href=(format!("/?tab=overview&day={}&include_sleep_listens=false", insights.day)) {
                            "Exclude asleep tracks"
                        }
                    } @else {
                        (insights.music_likely_asleep_day) " asleep excluded · "
                        a href=(format!("/?tab=overview&day={}&include_sleep_listens=true", insights.day)) {
                            "Include asleep"
                        }
                    }
                }
                @if let Some((track, artist)) = insights.music_recent_tracks.first() {
                    div style="margin-top:0.2rem;color:var(--text-dim);" {
                        "Latest: " (track) " — " (artist)
                    }
                }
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
            "pill pill-sky",
            format!("{device_name} collection paused ({dur})"),
            "paused",
        ),
        GapKind::AgentStopped => (
            "gap-card",
            "pill pill-amber",
            format!("{device_name} collector stopped ({dur})"),
            "stopped",
        ),
        GapKind::Unexplained => (
            "gap-card gap-unexplained",
            "pill pill-coral",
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
                        span class="pill pill-sky" { (merged.segment_count) " merged" }
                    }
                    @if has_skew {
                        span class="pill pill-amber" { "future_timestamp" }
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
                    @if let Some(seq) = ev.seq { " · seq=" (seq) }
                    @if let Some(epoch) = &ev.epoch { " · epoch=" (epoch) }
                    @if let Some(val) = ev.value { " · value=" (val) }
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
            (label, "pill pill-slate", false)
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
            (label, "pill pill-slate", false)
        }
        "app_focus" => {
            let app = ev
                .metadata
                .get("app")
                .and_then(Value::as_str)
                .unwrap_or("Laptop focus");
            let cat = queries::classify_laptop_app(app);
            (format!("{app} [{cat}]"), "pill pill-accent", false)
        }
        "steps" => {
            let count = ev.value.unwrap_or(0.0).round() as i64;
            let origin = ev
                .metadata
                .get("origin_package")
                .and_then(Value::as_str)
                .unwrap_or("health.connect");
            (format!("{count} steps ({origin})"), "pill pill-sky", false)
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
            (format!("{count} notification(s) · {pkg}"), "pill pill-slate", true)
        }
        "battery_sample" => {
            let pct = ev
                .metadata
                .get("battery_pct")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| ev.value.unwrap_or(0.0).round() as i64);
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
            (
                format!(
                    "Phone battery {pct}%{}",
                    if chg { format!(" (charging · {src})") } else { String::new() }
                ),
                "pill pill-accent",
                true,
            )
        }
        "device_lifecycle" => {
            let state = ev
                .metadata
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("lifecycle");
            (format!("Lifecycle: {state}"), "pill", true)
        }
        "screen_state" => {
            let state = ev
                .metadata
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("screen");
            (format!("Screen {state}"), "pill", true)
        }
        "usage_checkpoint" => ("Usage checkpoint".to_owned(), "pill", true),
        "system_sample" => {
            let cpu = ev.metadata.get("cpu_pct").and_then(Value::as_f64);
            let temp = ev.metadata.get("temp_c").and_then(Value::as_f64);
            let slow = ev
                .metadata
                .get("slowdown")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut summary = match (cpu, temp) {
                (Some(c), Some(t)) => format!("System sample · CPU {c:.1}% · {t:.0}°C"),
                (Some(c), None) => format!("System sample · CPU {c:.1}%"),
                _ => "System sample".to_owned(),
            };
            if let (Some(rx), Some(tx)) = (
                ev.metadata.get("net_rx_kb_s").and_then(Value::as_f64),
                ev.metadata.get("net_tx_kb_s").and_then(Value::as_f64),
            ) && (rx >= 1.0 || tx >= 1.0)
            {
                summary.push_str(&format!(" · {}", format_net_rate(rx, tx)));
            }
            let pill = if slow { "pill pill-amber" } else { "pill" };
            (summary, pill, !slow)
        }
        _ => (format!("{} · {}", ev.source, ev.kind), "pill", false),
    }
}

fn format_rate_kb_s(kb_s: f64) -> String {
    if kb_s >= 1024.0 {
        format!("{:.1} MB/s", kb_s / 1024.0)
    } else {
        format!("{:.0} KB/s", kb_s)
    }
}

fn format_net_rate(rx_kb_s: f64, tx_kb_s: f64) -> String {
    format!("RX {} · TX {}", format_rate_kb_s(rx_kb_s), format_rate_kb_s(tx_kb_s))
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

        let r_evil = send(Some("https://evil.example"), None, Some("cross-site"))
            .await
            .unwrap();
        assert_eq!(r_evil.status(), StatusCode::FORBIDDEN);

        let r_missing = send(None, None, None).await.unwrap();
        assert_eq!(r_missing.status(), StatusCode::FORBIDDEN);

        let r_null = send(Some("null"), None, None).await.unwrap();
        assert_eq!(r_null.status(), StatusCode::FORBIDDEN);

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

    #[tokio::test]
    async fn post_sleep_override_and_music_sleep_toggle_work_with_csrf_guard() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_dashboard_sleep_ui_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let app = build_router(pool.clone());

        let evil = Request::builder()
            .method("POST")
            .uri("/sleep/override")
            .header(header::HOST, "100.75.204.81:8080")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ORIGIN, "https://evil.example")
            .body(Body::from("block_key=idle:100:200&decision=confirmed"))
            .unwrap();
        assert_eq!(app.clone().oneshot(evil).await.unwrap().status(), StatusCode::FORBIDDEN);

        let ok_req = Request::builder()
            .method("POST")
            .uri("/sleep/override")
            .header(header::HOST, "100.75.204.81:8080")
            .header(header::ORIGIN, "http://100.75.204.81:8080")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("block_key=idle:100:200&decision=confirmed&day=2026-11-08"))
            .unwrap();
        let ok_res = app.clone().oneshot(ok_req).await.unwrap();
        assert_eq!(ok_res.status(), StatusCode::SEE_OTHER);

        let phone = crate::devices::create_device(&pool, "a33-ui", telemetry_core::DeviceKind::Phone)
            .await
            .unwrap();
        let now = crate::devices::now_utc_ms();
        // Anchor to yesterday overnight (23:00..06:30 UTC) so test never depends on current wall-clock hour.
        let yesterday_midnight = ((now / 86_400_000) - 1) * 86_400_000;
        let off = yesterday_midnight - 3_600_000;
        let wake = yesterday_midnight + 23_400_000;
        let asleep_listen = yesterday_midnight + 3_600_000;
        let y_day = time::OffsetDateTime::from_unix_timestamp_nanos(
            i128::from(yesterday_midnight) * 1_000_000,
        )
        .unwrap()
        .date()
        .to_string();
        let two_days_ago = yesterday_midnight - 86_400_000;
        let idle_s = two_days_ago - 7_200_000; // 22:00 UTC two nights before yesterday
        let idle_e = two_days_ago - 1_800_000; // 23:30 UTC (90m continuous)
        let idle_key = format!("idle:{idle_s}:{idle_e}");
        sqlx::query("INSERT INTO raw_events (id, device_id, epoch, seq, source, external_id, payload, received_at_utc_ms) VALUES ('r1', ?, 'e', 1, 'phone', NULL, '{}', ?), ('r2', ?, 'e', 2, 'phone', NULL, '{}', ?), ('r3', ?, 'e', 3, 'phone', NULL, '{}', ?), ('r4', ?, 'e', 4, 'phone', NULL, '{}', ?), ('rl1', NULL, NULL, NULL, 'listenbrainz', 'ext1', '{}', ?);")
            .bind(&phone.id).bind(now)
            .bind(&phone.id).bind(now)
            .bind(&phone.id).bind(now)
            .bind(&phone.id).bind(now)
            .bind(now)
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, external_id, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms) VALUES
            ('e1', 'r1', ?, 'e', 1, 'phone', 'screen_state', NULL, ?, ?, 0, NULL, '{\"state\":\"screen_off\"}', ?),
            ('e2', 'r2', ?, 'e', 2, 'phone', 'screen_state', NULL, ?, ?, 0, NULL, '{\"state\":\"screen_on\"}', ?),
            ('e3', 'r3', ?, 'e', 3, 'phone', 'screen_session', NULL, ?, ?, 0, 5400, '{\"app\":\"SocialApp\",\"session_id\":\"s_ui\",\"closed_reason\":\"app_switch\"}', ?),
            ('e4', 'r4', ?, 'e', 4, 'phone', 'battery_sample', NULL, ?, ?, 0, 80, '{\"battery_pct\":80,\"is_charging\":true}', ?),
            ('el1', 'rl1', NULL, NULL, NULL, 'listenbrainz', 'listen', 'ext1', ?, ?, 0, NULL, '{\"track_name\":\"Night Track\",\"artist_name\":\"Sleep Artist\"}', ?);")
            .bind(&phone.id).bind(off).bind(off).bind(now)
            .bind(&phone.id).bind(wake).bind(wake).bind(now)
            .bind(&phone.id).bind(idle_s).bind(idle_e).bind(now)
            .bind(&phone.id).bind(idle_s + 60_000).bind(idle_s + 60_000).bind(now)
            .bind(asleep_listen).bind(asleep_listen).bind(now)
            .execute(&pool).await.unwrap();

        let page_excluded = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/?day={y_day}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let html_excluded = String::from_utf8(
            axum::body::to_bytes(page_excluded.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(html_excluded.contains("Include asleep"));
        assert!(!html_excluded.contains("Sleep Artist (1)"));
        assert!(html_excluded.contains("Idle-Screen Check"));

        let confirm_idle = Request::builder()
            .method("POST")
            .uri("/sleep/override")
            .header(header::HOST, "100.75.204.81:8080")
            .header(header::ORIGIN, "http://100.75.204.81:8080")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("block_key={idle_key}&decision=confirmed&day={y_day}")))
            .unwrap();
        assert_eq!(app.clone().oneshot(confirm_idle).await.unwrap().status(), StatusCode::SEE_OTHER);

        let page_after_confirm = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/?day={y_day}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let html_after_confirm = String::from_utf8(
            axum::body::to_bytes(page_after_confirm.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            !html_after_confirm.contains("Idle-Screen Check"),
            "confirmed idle check must disappear from Overview"
        );

        let health_page = app
            .clone()
            .oneshot(Request::builder().uri("/?tab=health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let health_html = String::from_utf8(
            axum::body::to_bytes(health_page.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(health_html.contains("Idle-Screen Sleep Overrides"));

        let page_included = app
            .oneshot(
                Request::builder()
                    .uri(format!("/?day={y_day}&include_sleep_listens=true"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let html_included = String::from_utf8(
            axum::body::to_bytes(page_included.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(html_included.contains("Exclude asleep tracks"));
        assert!(html_included.contains("Sleep Artist (1)"));

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[test]
    fn backup_marker_parsing_and_freshness_rendering() {
        let now_ms = 1_796_083_200_000i64;
        let fresh_marker = super::parse_backup_marker_str(
            r#"{"timestamp_utc_ms":1796076000000,"mode":"verify","verified":true}"#,
        )
        .expect("valid backup marker json");
        let fresh_html = super::render_backup_status(Some(&fresh_marker), now_ms).into_string();
        assert!(fresh_html.contains("Last backup"));
        assert!(fresh_html.contains("pill-accent"));
        assert!(fresh_html.contains("2h ago"));
        assert!(fresh_html.contains("mode verify"));
        assert!(fresh_html.contains("verified"));

        let stale_marker = super::parse_backup_marker_str(
            r#"{"timestamp_utc_ms":1795900000000,"mode":"daily","verified":false}"#,
        )
        .expect("valid stale backup marker json");
        let stale_html = super::render_backup_status(Some(&stale_marker), now_ms).into_string();
        assert!(stale_html.contains("pill-amber"));

        let missing_html = super::render_backup_status(None, now_ms).into_string();
        assert!(missing_html.contains("no marker"));
    }

    #[tokio::test]
    async fn partial_swap_assets_and_net_formatting() {
        assert_eq!(super::format_net_rate(12_631.0, 129.0), "RX 12.3 MB/s · TX 129 KB/s");

        let pool = db::open_pool(std::path::Path::new(":memory:")).await.unwrap();
        let app = build_router(pool.clone());

        let partial = app
            .clone()
            .oneshot(Request::builder().uri("/?tab=overview&partial=1").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(partial.status(), StatusCode::OK);
        let p_body = String::from_utf8(
            axum::body::to_bytes(partial.into_body(), usize::MAX).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(!p_body.contains("<!DOCTYPE html>"));
        assert!(p_body.contains("id=\"live-poller\""));
        assert!(p_body.contains("id=\"sidebar-devices\""));

        for asset in ["/assets/htmx.min.js", "/assets/uPlot.iife.min.js", "/assets/uPlot.min.css"] {
            let res = app
                .clone()
                .oneshot(Request::builder().uri(asset).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "asset {asset}");
        }
    }
}
