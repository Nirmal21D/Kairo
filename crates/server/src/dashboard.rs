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
use time::{OffsetDateTime, UtcOffset, format_description};

use crate::{
    analytics,
    doomscroll::{self, DoomscrollQuery},
    queries::{self, CoverageQuery, EventQuery},
    sleep::{self, SleepOverrideDecision},
};

mod health;
mod music;
mod navigation;
mod overview;
mod settings;
mod timeline;

/// Vendored pre-built htmx 2.0.4 and uPlot 1.6.31 embedded in the server binary (no CDN).
const HTMX_JS: &str = include_str!("../assets/htmx.min.js");
const UPLOT_JS: &str = include_str!("../assets/uPlot.iife.min.js");
const UPLOT_CSS: &str = include_str!("../assets/uPlot.min.css");

const BASE_CSS: &str = include_str!("../assets/dashboard.css");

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
pub async fn uplot_js() -> impl IntoResponse {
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
pub async fn events_partial(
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

pub(crate) fn format_local_time(utc_ms: i64, tz_offset_secs: i32) -> String {
    let Ok(utc_dt) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(utc_ms) * 1_000_000)
    else {
        return format!("{utc_ms}ms");
    };
    let offset = UtcOffset::from_whole_seconds(tz_offset_secs).unwrap_or(UtcOffset::UTC);
    let local_dt = utc_dt.to_offset(offset);
    let Ok(fmt) =
        format_description::parse_borrowed::<2>("[year]-[month]-[day] [hour]:[minute]:[second]")
    else {
        return local_dt.to_string();
    };
    local_dt
        .format(&fmt)
        .unwrap_or_else(|_| local_dt.to_string())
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
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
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
                .body(Body::from(
                    "packages=com.instagram.android&threshold_mins=15",
                ))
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
        assert_eq!(
            app.clone().oneshot(evil).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        let ok_req = Request::builder()
            .method("POST")
            .uri("/sleep/override")
            .header(header::HOST, "100.75.204.81:8080")
            .header(header::ORIGIN, "http://100.75.204.81:8080")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(
                "block_key=idle:100:200&decision=confirmed&day=2026-11-08",
            ))
            .unwrap();
        let ok_res = app.clone().oneshot(ok_req).await.unwrap();
        assert_eq!(ok_res.status(), StatusCode::SEE_OTHER);

        let phone =
            crate::devices::create_device(&pool, "a33-ui", telemetry_core::DeviceKind::Phone)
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
            .body(Body::from(format!(
                "block_key={idle_key}&decision=confirmed&day={y_day}"
            )))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(confirm_idle).await.unwrap().status(),
            StatusCode::SEE_OTHER
        );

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
            .oneshot(
                Request::builder()
                    .uri("/?tab=health")
                    .body(Body::empty())
                    .unwrap(),
            )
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
        let fresh_marker = super::health::parse_backup_marker_str(
            r#"{"timestamp_utc_ms":1796076000000,"mode":"verify","verified":true}"#,
        )
        .expect("valid backup marker json");
        let fresh_html = super::health::render_backup_status(Some(&fresh_marker), now_ms).into_string();
        assert!(fresh_html.contains("Last backup"));
        assert!(fresh_html.contains("pill-accent"));
        assert!(fresh_html.contains("2h ago"));
        assert!(fresh_html.contains("mode verify"));
        assert!(fresh_html.contains("verified"));

        let stale_marker = super::health::parse_backup_marker_str(
            r#"{"timestamp_utc_ms":1795900000000,"mode":"daily","verified":false}"#,
        )
        .expect("valid stale backup marker json");
        let stale_html = super::health::render_backup_status(Some(&stale_marker), now_ms).into_string();
        assert!(stale_html.contains("pill-amber"));

        let missing_html = super::health::render_backup_status(None, now_ms).into_string();
        assert!(missing_html.contains("no marker"));
    }

    #[tokio::test]
    async fn partial_swap_assets_and_net_formatting() {
        assert_eq!(
            super::timeline::format_net_rate(12_631.0, 129.0),
            "RX 12.3 MB/s · TX 129 KB/s"
        );

        let pool = db::open_pool(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        let app = build_router(pool.clone());

        let partial = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/?tab=overview&partial=1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(partial.status(), StatusCode::OK);
        let p_body = String::from_utf8(
            axum::body::to_bytes(partial.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(!p_body.contains("<!DOCTYPE html>"));
        assert!(p_body.contains("id=\"live-poller\""));
        assert!(p_body.contains("id=\"sidebar-devices\""));

        for asset in [
            "/assets/htmx.min.js",
            "/assets/uPlot.iife.min.js",
            "/assets/uPlot.min.css",
        ] {
            let res = app
                .clone()
                .oneshot(Request::builder().uri(asset).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "asset {asset}");
        }
    }
}
