use axum::{
    Form,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use maud::{DOCTYPE, html};
use serde::Deserialize;
use sqlx::SqlitePool;
use telemetry_core::PROJECT_NAME;

use super::{
    BASE_CSS, HTMX_JS, UPLOT_CSS, UPLOT_JS, health, navigation, overview, settings, timeline,
};
use crate::{
    analytics,
    doomscroll::{self, DoomscrollQuery},
    queries::{self, CoverageQuery, EventQuery},
    sleep::{self, SleepOverrideDecision},
};
#[derive(Debug, Default, Deserialize)]
pub(crate) struct DashboardQuery {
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
pub(crate) async fn htmx_js() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        HTMX_JS,
    )
}

/// `GET /assets/uPlot.iife.min.js` — serves vendored uPlot bundle.
pub(crate) async fn uplot_js() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        UPLOT_JS,
    )
}

/// `GET /assets/uPlot.min.css` — serves vendored uPlot stylesheet.
pub(crate) async fn uplot_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        UPLOT_CSS,
    )
}

/// `GET /` — Calm Oura-style server-rendered hub overview, timeline, system health, and settings.
pub(crate) async fn index(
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

    let (insights, devices_list, rich, steps_summary, connectors, coverage, events, sources) =
        tokio::try_join!(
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
        queries::get_music_summary_opts(
            &pool,
            &insights.sleep_summary.nights,
            include_sleep_listens
        ),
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
        (navigation::render_topbar(tab_title, active_tab, &insights))

        @match active_tab {
            "timeline" => (timeline::render_timeline_tab(&sources, &devices_list, &event_filter, &timeline_items, events.len())),
            "health" => (health::render_health_tab(
                &insights, &coverage, &rich, &connectors, &devices_list,
            )),
            "settings" => (settings::render_settings_tab(&doom_cfg, &doom_sessions, &devices_list)),
            _ => (overview::render_overview_tab(&insights, &cross_analytics, &steps_summary, &insights.sleep_summary, &music_summary, &connectors, &doom_cfg, &doom_sessions, &timeline_items)),
        }
    };

    let is_partial = matches!(query.partial.as_deref().map(str::trim), Some("1" | "true"));
    if is_partial {
        let frag = html! {
            (main_inner)
            (navigation::render_sidebar_devices(&devices_list, true))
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
                    (navigation::render_sidebar(active_tab, &insights, &devices_list, events.len()))
                    main id="main-content" class="main-area" {
                        (main_inner)
                    }
                }
                (navigation::render_mobile_nav(active_tab, &insights.day))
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
pub(crate) async fn events_partial(
    State(pool): State<SqlitePool>,
    Query(filter): Query<EventQuery>,
) -> Result<Html<String>, Response> {
    let events = queries::list_events(&pool, &filter)
        .await
        .map_err(internal_err)?;
    let timeline_items = queries::build_timeline_items(&events);
    Ok(Html(
        timeline::render_timeline_list(&timeline_items, events.len()).into_string(),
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
pub(crate) async fn update_sleep_override(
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
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "decision must be confirmed or rejected",
            )
                .into_response());
        }
    };
    sleep::set_sleep_override(&pool, key, decision, None, None)
        .await
        .map_err(internal_err)?;

    let tab = match form.tab.as_deref().map(str::trim) {
        Some("timeline" | "health" | "settings" | "overview") => {
            form.tab.as_deref().unwrap_or("overview")
        }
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
        && matches!(
            fetch_site.to_ascii_lowercase().as_str(),
            "cross-site" | "none"
        )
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
pub(crate) async fn update_doomscroll_settings(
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

fn internal_err(err: sqlx::Error) -> Response {
    tracing::error!(error = %err, "dashboard query failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("database query error: {err}"),
    )
        .into_response()
}
