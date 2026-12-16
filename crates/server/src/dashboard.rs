use time::{OffsetDateTime, UtcOffset, format_description};

mod handlers;
mod health;
mod music;
mod navigation;
mod overview;
mod settings;
mod timeline;

pub(crate) use handlers::{
    events_partial, htmx_js, index, revoke_device_handler, start_device_pairing,
    update_doomscroll_settings, update_sleep_override, uplot_css, uplot_js,
};

/// Vendored pre-built htmx 2.0.4 and uPlot 1.6.31 embedded in the server binary (no CDN).
const HTMX_JS: &str = include_str!("../assets/htmx.min.js");
const UPLOT_JS: &str = include_str!("../assets/uPlot.iife.min.js");
const UPLOT_CSS: &str = include_str!("../assets/uPlot.min.css");

const BASE_CSS: &str = include_str!("../assets/dashboard.css");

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

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    use crate::{build_router, db, doomscroll};

    #[tokio::test]
    async fn dashboard_query_errors_hide_database_details_from_clients() {
        let pool = db::open_pool(std::path::Path::new(":memory:"))
            .await
            .expect("in-memory database opens");
        pool.close().await;
        let app = build_router(pool);
        let response = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = String::from_utf8(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert_eq!(body, "internal server error");
        assert!(!body.contains("closed pool"));
    }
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
                .header(header::HOST, "100.64.0.1:8080")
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
            Some("http://100.64.0.1:8080"),
            Some("http://100.64.0.1:8080/"),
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
            .header(header::HOST, "100.64.0.1:8080")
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
            .header(header::HOST, "100.64.0.1:8080")
            .header(header::ORIGIN, "http://100.64.0.1:8080")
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
            .header(header::HOST, "100.64.0.1:8080")
            .header(header::ORIGIN, "http://100.64.0.1:8080")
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
        let fresh_html =
            super::health::render_backup_status(Some(&fresh_marker), now_ms).into_string();
        assert!(fresh_html.contains("Last backup"));
        assert!(fresh_html.contains("pill-accent"));
        assert!(fresh_html.contains("2h ago"));
        assert!(fresh_html.contains("mode verify"));
        assert!(fresh_html.contains("verified"));
        assert!(fresh_html.contains("Local C: only"));

        let offdrive_ok = super::health::parse_backup_marker_str(
            r#"{"timestamp_utc_ms":1796076000000,"mode":"daily","verified":false,"secondary_configured":true,"secondary_ok":true}"#,
        )
        .expect("valid off-drive ok marker json");
        let offdrive_ok_html =
            super::health::render_backup_status(Some(&offdrive_ok), now_ms).into_string();
        assert!(offdrive_ok_html.contains("Off-drive OK"));

        let offdrive_fail = super::health::parse_backup_marker_str(
            r#"{"timestamp_utc_ms":1796076000000,"mode":"daily","verified":false,"secondary_configured":true,"secondary_ok":false}"#,
        )
        .expect("valid off-drive fail marker json");
        let offdrive_fail_html =
            super::health::render_backup_status(Some(&offdrive_fail), now_ms).into_string();
        assert!(offdrive_fail_html.contains("Off-drive failed"));
        assert!(offdrive_fail_html.contains("pill-coral"));

        let stale_marker = super::health::parse_backup_marker_str(
            r#"{"timestamp_utc_ms":1795900000000,"mode":"daily","verified":false}"#,
        )
        .expect("valid stale backup marker json");
        let stale_html =
            super::health::render_backup_status(Some(&stale_marker), now_ms).into_string();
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
