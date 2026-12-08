use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, SqlitePool};
use time::{OffsetDateTime, UtcOffset};

use crate::devices;

const MIN_SLEEP_MS: i64 = 3 * 3_600_000;
const MERGE_OFF_GAP_MS: i64 = 60_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferredSleepNight {
    pub wake_day: String,
    pub sleep_start_utc_ms: i64,
    pub wake_utc_ms: i64,
    pub tz_offset_secs: i32,
    pub duration_secs: i64,
    pub charging_during: bool,
    pub confidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdleSuspectedBlock {
    pub block_key: String,
    pub app: String,
    pub app_start_utc_ms: i64,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub tz_offset_secs: i32,
    pub charging: bool,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SleepOverrideDecision {
    Confirmed,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPhoneSessionChunk {
    pub kind: String,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub tz_offset_secs: i32,
    pub session_id: Option<String>,
    pub app: Option<String>,
    pub closed_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescedPhoneSession {
    pub session_id: String,
    pub app: String,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub tz_offset_secs: i32,
    pub closed_reason: Option<String>,
    pub chunk_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaggedListen {
    pub start_utc_ms: i64,
    pub likely_asleep: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SleepSummaryResponse {
    pub count: usize,
    pub avg_sleep_secs: i64,
    pub disclaimer: String,
    pub nights: Vec<InferredSleepNight>,
    #[serde(default)]
    pub idle_suspected: Vec<IdleSuspectedBlock>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SleepQuery {
    #[serde(default)]
    pub days: Option<i64>,
}

#[derive(Debug, FromRow)]
struct SleepSourceRow {
    kind: String,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
    metadata: String,
}

#[derive(Debug, Clone)]
struct Span {
    start: i64,
    end: i64,
    tz: i32,
}

/// Infers approximate overnight sleep windows purely from phone `screen_state`
/// (`screen_off`/`locked` -> `screen_on`/`unlocked`) stretches >= 3h where no
/// phone foreground session (>60s) or active (`idle != true`) laptop `app_focus` (>60s) overlaps.
pub async fn compute_inferred_sleep(
    pool: &SqlitePool,
    days: i64,
) -> Result<SleepSummaryResponse, sqlx::Error> {
    compute_inferred_sleep_at(pool, days, devices::now_utc_ms()).await
}

/// Deterministic version anchored at `now_ms` for static fixture replay tests.
pub async fn compute_inferred_sleep_at(
    pool: &SqlitePool,
    days: i64,
    now_ms: i64,
) -> Result<SleepSummaryResponse, sqlx::Error> {
    let clamped_days = days.clamp(1, 30);
    let lookback_ms = (clamped_days + 2) * 86_400_000;
    let since_ms = now_ms.saturating_sub(lookback_ms);

    let rows = sqlx::query_as::<_, SleepSourceRow>(
        "SELECT kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata
         FROM events
         WHERE start_utc_ms >= ?
           AND kind IN ('screen_state', 'screen_session', 'app_focus', 'battery_sample')
         ORDER BY start_utc_ms ASC, id ASC;",
    )
    .bind(since_ms)
    .fetch_all(pool)
    .await?;

    let mut off_spans: Vec<Span> = Vec::new();
    let mut open_off: Option<(i64, i32)> = None;
    let mut active_blocks: Vec<(i64, i64)> = Vec::new();
    let mut charging_points: Vec<i64> = Vec::new();

    for row in rows {
        match row.kind.as_str() {
            "screen_state" => {
                let state = serde_json::from_str::<Value>(&row.metadata)
                    .ok()
                    .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_owned));
                match state.as_deref() {
                    Some("screen_off" | "locked") => {
                        if open_off.is_none() {
                            open_off = Some((row.start_utc_ms, row.tz_offset_secs));
                        }
                    }
                    Some("screen_on" | "unlocked") => {
                        if let Some((s, tz)) = open_off.take()
                            && row.start_utc_ms > s
                        {
                            off_spans.push(Span {
                                start: s,
                                end: row.start_utc_ms,
                                tz,
                            });
                        }
                    }
                    _ => {}
                }
            }
            "screen_session" => {
                if row.end_utc_ms - row.start_utc_ms > 60_000 {
                    active_blocks.push((row.start_utc_ms, row.end_utc_ms));
                }
            }
            "app_focus" => {
                let is_idle = serde_json::from_str::<Value>(&row.metadata)
                    .ok()
                    .and_then(|v| v.get("idle").and_then(Value::as_bool))
                    .unwrap_or(false);
                if !is_idle && row.end_utc_ms - row.start_utc_ms > 60_000 {
                    active_blocks.push((row.start_utc_ms, row.end_utc_ms));
                }
            }
            "battery_sample" => {
                let is_chg = serde_json::from_str::<Value>(&row.metadata)
                    .ok()
                    .and_then(|v| v.get("is_charging").and_then(Value::as_bool))
                    .unwrap_or(false);
                if is_chg {
                    charging_points.push(row.start_utc_ms);
                }
            }
            _ => {}
        }
    }

    // Merge contiguous off/lock spans with tiny <= 60s boundary noise.
    let mut merged_off: Vec<Span> = Vec::new();
    for sp in off_spans {
        if let Some(last) = merged_off.last_mut()
            && sp.start <= last.end + MERGE_OFF_GAP_MS
        {
            last.end = last.end.max(sp.end);
        } else {
            merged_off.push(sp);
        }
    }

    // Split any off-span overlapped by active phone/laptop usage > 60s.
    let mut quiet_spans = merged_off;
    for (b_start, b_end) in active_blocks {
        let mut next = Vec::with_capacity(quiet_spans.len());
        for sp in quiet_spans {
            if b_end <= sp.start || b_start >= sp.end {
                next.push(sp);
            } else {
                if b_start > sp.start {
                    next.push(Span {
                        start: sp.start,
                        end: b_start,
                        tz: sp.tz,
                    });
                }
                if b_end < sp.end {
                    next.push(Span {
                        start: b_end,
                        end: sp.end,
                        tz: sp.tz,
                    });
                }
            }
        }
        quiet_spans = next;
    }

    // Keep stretches >= 3h ending in overnight/morning hours (local hour < 14 or started >= 19).
    let mut best_by_wake_day: BTreeMap<String, InferredSleepNight> = BTreeMap::new();
    let mut seen_days: HashMap<String, i64> = HashMap::new();

    for sp in quiet_spans {
        let dur_ms = sp.end - sp.start;
        if dur_ms < MIN_SLEEP_MS {
            continue;
        }
        let offset = UtcOffset::from_whole_seconds(sp.tz).unwrap_or(UtcOffset::UTC);
        let Some(start_local) = local_dt(sp.start, offset) else {
            continue;
        };
        let Some(wake_local) = local_dt(sp.end, offset) else {
            continue;
        };

        let start_hr = start_local.hour();
        let wake_hr = wake_local.hour();
        let overnight_like = start_hr >= 19 || start_hr < 7 || wake_hr < 14;
        if !overnight_like {
            continue;
        }

        let wake_day = wake_local.date().to_string();
        let charging_during = charging_points
            .iter()
            .any(|&ts| ts >= sp.start && ts <= sp.end);
        let confidence = if charging_during && dur_ms >= 5 * 3_600_000 {
            "medium (screen-off + charging)".to_owned()
        } else {
            "estimate (screen-off only)".to_owned()
        };

        let replace = seen_days
            .get(&wake_day)
            .is_none_or(|&prev| dur_ms > prev);
        if replace {
            seen_days.insert(wake_day.clone(), dur_ms);
            best_by_wake_day.insert(
                wake_day.clone(),
                InferredSleepNight {
                    wake_day,
                    sleep_start_utc_ms: sp.start,
                    wake_utc_ms: sp.end,
                    tz_offset_secs: sp.tz,
                    duration_secs: dur_ms / 1000,
                    charging_during,
                    confidence,
                },
            );
        }
    }

    let mut nights: Vec<InferredSleepNight> = best_by_wake_day.into_values().rev().collect();
    nights.truncate(clamped_days as usize);

    let avg_sleep_secs = if nights.is_empty() {
        0
    } else {
        nights.iter().map(|n| n.duration_secs).sum::<i64>() / nights.len() as i64
    };

    Ok(SleepSummaryResponse {
        count: nights.len(),
        avg_sleep_secs,
        disclaimer: "Rough estimate inferred from overnight phone screen-off stretches with no laptop activity.".to_owned(),
        nights,
        idle_suspected: Vec::new(),
    })
}

/// Placeholder stub (unimplemented): preserves each `screen_session` chunk unmerged.
pub fn coalesce_phone_sessions(events: &[RawPhoneSessionChunk]) -> Vec<CoalescedPhoneSession> {
    events
        .iter()
        .filter(|e| e.kind == "screen_session")
        .map(|e| CoalescedPhoneSession {
            session_id: e.session_id.clone().unwrap_or_default(),
            app: e.app.clone().unwrap_or_else(|| "app".to_owned()),
            start_utc_ms: e.start_utc_ms,
            end_utc_ms: e.end_utc_ms,
            tz_offset_secs: e.tz_offset_secs,
            closed_reason: e.closed_reason.clone(),
            chunk_count: 1,
        })
        .collect()
}

/// Placeholder stub (unimplemented): stores nothing yet.
pub async fn set_sleep_override(
    _pool: &SqlitePool,
    _block_key: &str,
    _decision: SleepOverrideDecision,
    _custom_start_utc_ms: Option<i64>,
    _custom_end_utc_ms: Option<i64>,
) -> Result<(), sqlx::Error> {
    Ok(())
}

/// Placeholder stub (unimplemented): returns empty list until likely_asleep derivation lands.
pub async fn classify_listens_for_sleep(
    _pool: &SqlitePool,
    _since_ms: i64,
    _until_ms: i64,
    _sleep: &SleepSummaryResponse,
    _include_sleep_listens: bool,
) -> Result<Vec<TaggedListen>, sqlx::Error> {
    Ok(Vec::new())
}

fn local_dt(utc_ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(utc_ms) * 1_000_000).ok()?;
    Some(dt.to_offset(offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, devices};
    use telemetry_core::DeviceKind;

    #[tokio::test]
    async fn infers_overnight_sleep_and_splits_when_laptop_or_phone_active() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_sleep_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let phone = devices::create_device(&pool, "a33", DeviceKind::Phone).await.unwrap();
        let laptop = devices::create_device(&pool, "g15", DeviceKind::Laptop).await.unwrap();

        let now = devices::now_utc_ms();
        let tz = 0; // UTC for test simplicity
        // Anchor night near "yesterday 23:00 UTC -> today 06:30 UTC" (7.5h) inside recent window.
        let today_midnight = (now / 86_400_000) * 86_400_000;
        let sleep_start = today_midnight - 3_600_000; // 23:00
        let wake = today_midnight + 23_400_000; // 06:30

        sqlx::query("INSERT INTO raw_events (id, device_id, epoch, seq, source, payload, received_at_utc_ms) VALUES ('r1', ?, 'ep', 1, 'phone', '{}', ?), ('r2', ?, 'ep', 2, 'phone', '{}', ?), ('r3', ?, 'ep', 3, 'phone', '{}', ?), ('r4', ?, 'ep', 1, 'laptop', '{}', ?);")
            .bind(&phone.id).bind(now)
            .bind(&phone.id).bind(now)
            .bind(&phone.id).bind(now)
            .bind(&laptop.id).bind(now)
            .execute(&pool).await.unwrap();

        sqlx::query("INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms) VALUES
            ('e1', 'r1', ?, 'ep', 1, 'phone', 'screen_state', ?, ?, ?, NULL, '{\"state\":\"screen_off\"}', ?),
            ('e2', 'r2', ?, 'ep', 2, 'phone', 'screen_state', ?, ?, ?, NULL, '{\"state\":\"screen_on\"}', ?),
            ('e3', 'r3', ?, 'ep', 3, 'phone', 'battery_sample', ?, ?, ?, 80, '{\"battery_pct\":80,\"is_charging\":true,\"charge_source\":\"ac\"}', ?),
            ('e4', 'r4', ?, 'ep', 1, 'laptop', 'app_focus', ?, ?, ?, 900, '{\"app\":\"Code.exe\"}', ?);")
            .bind(&phone.id).bind(sleep_start).bind(sleep_start).bind(tz).bind(now)
            .bind(&phone.id).bind(wake).bind(wake).bind(tz).bind(now)
            // Laptop briefly active from 00:00 -> 00:15 splits off the 1h pre-midnight piece, leaving 00:15 -> 06:30 (6.25h)!
            .bind(&phone.id).bind(today_midnight + 3_600_000).bind(today_midnight + 3_600_000).bind(tz).bind(now)
            .bind(&laptop.id).bind(today_midnight).bind(today_midnight + 900_000).bind(tz).bind(now)
            .execute(&pool).await.unwrap();

        let summary = compute_inferred_sleep(&pool, 7).await.unwrap();
        assert_eq!(summary.count, 1);
        assert_eq!(summary.nights[0].duration_secs, 6 * 3600 + 15 * 60);
        assert!(summary.nights[0].charging_during);
        assert!(summary.nights[0].confidence.contains("charging"));

        drop(pool);
        let _ = std::fs::remove_file(&path);
    }

    async fn run_laptop_idle_split_fixture(idle_flag: bool) -> SleepSummaryResponse {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_sleep_idle_{}_{}.db",
            idle_flag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let phone = devices::create_device(&pool, "a33", DeviceKind::Phone).await.unwrap();
        let laptop = devices::create_device(&pool, "g15", DeviceKind::Laptop).await.unwrap();

        let now = devices::now_utc_ms();
        let tz = 0;
        let yesterday_midnight = ((now / 86_400_000) - 1) * 86_400_000;
        let sleep_start = yesterday_midnight - 3_600_000; // day-2 23:00 UTC
        let wake = yesterday_midnight + 23_400_000; // yesterday 06:30 UTC
        let focus_start = yesterday_midnight + 3_600_000; // yesterday 01:00 UTC
        let focus_end = yesterday_midnight + 9_000_000; // yesterday 02:30 UTC (90m)
        let focus_meta = format!("{{\"app\":\"brave.exe\",\"idle\":{idle_flag}}}");

        sqlx::query("INSERT INTO raw_events (id, device_id, epoch, seq, source, payload, received_at_utc_ms) VALUES ('r1', ?, 'ep', 1, 'phone', '{}', ?), ('r2', ?, 'ep', 2, 'phone', '{}', ?), ('r3', ?, 'ep', 1, 'laptop', '{}', ?);")
            .bind(&phone.id).bind(now)
            .bind(&phone.id).bind(now)
            .bind(&laptop.id).bind(now)
            .execute(&pool).await.unwrap();

        sqlx::query("INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms) VALUES
            ('e1', 'r1', ?, 'ep', 1, 'phone', 'screen_state', ?, ?, ?, NULL, '{\"state\":\"screen_off\"}', ?),
            ('e2', 'r2', ?, 'ep', 2, 'phone', 'screen_state', ?, ?, ?, NULL, '{\"state\":\"screen_on\"}', ?),
            ('e3', 'r3', ?, 'ep', 1, 'laptop', 'app_focus', ?, ?, ?, 5400, ?, ?);")
            .bind(&phone.id).bind(sleep_start).bind(sleep_start).bind(tz).bind(now)
            .bind(&phone.id).bind(wake).bind(wake).bind(tz).bind(now)
            .bind(&laptop.id).bind(focus_start).bind(focus_end).bind(tz).bind(focus_meta).bind(now)
            .execute(&pool).await.unwrap();

        let summary = compute_inferred_sleep(&pool, 7).await.unwrap();
        drop(pool);
        let _ = std::fs::remove_file(&path);
        summary
    }

    #[tokio::test]
    async fn idle_laptop_app_focus_does_not_split_sleep() {
        let summary = run_laptop_idle_split_fixture(true).await;
        assert_eq!(summary.count, 1);
        assert_eq!(summary.nights[0].duration_secs, 7 * 3600 + 30 * 60);
    }

    #[tokio::test]
    async fn active_laptop_app_focus_splits_sleep() {
        let summary = run_laptop_idle_split_fixture(false).await;
        assert_eq!(summary.count, 1);
        assert_eq!(summary.nights[0].duration_secs, 4 * 3600);
    }

    #[derive(Deserialize)]
    struct StrippedFixtureEvent {
        source: String,
        kind: String,
        start_utc_ms: i64,
        end_utc_ms: i64,
        tz_offset_secs: i32,
        metadata: Value,
    }

    async fn open_test_db_with_devices(tag: &str) -> (std::path::PathBuf, SqlitePool, String, String) {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_sleep_{tag}_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let phone = devices::create_device(&pool, "a33-test", DeviceKind::Phone).await.unwrap();
        let laptop = devices::create_device(&pool, "g15-test", DeviceKind::Laptop).await.unwrap();
        (path, pool, phone.id, laptop.id)
    }

    async fn insert_fixture_event(
        pool: &SqlitePool,
        idx: usize,
        device_id: Option<&str>,
        source: &str,
        kind: &str,
        start_utc_ms: i64,
        end_utc_ms: i64,
        tz_offset_secs: i32,
        metadata: &Value,
    ) {
        let raw_id = format!("r_fix_{idx}");
        let ev_id = format!("e_fix_{idx}");
        let ext_id = device_id.is_none().then(|| format!("ext_{idx}"));
        let epoch = device_id.map(|_| "ep");
        let seq = device_id.map(|_| (idx as i64) + 1);
        let meta_str = serde_json::to_string(metadata).unwrap();
        sqlx::query("INSERT INTO raw_events (id, device_id, epoch, seq, source, external_id, payload, received_at_utc_ms) VALUES (?, ?, ?, ?, ?, ?, '{}', ?);")
            .bind(&raw_id).bind(device_id).bind(epoch).bind(seq).bind(source).bind(ext_id.as_deref()).bind(end_utc_ms)
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, external_id, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?);")
            .bind(&ev_id).bind(&raw_id).bind(device_id).bind(epoch).bind(seq).bind(source).bind(kind).bind(ext_id.as_deref())
            .bind(start_utc_ms).bind(end_utc_ms).bind(tz_offset_secs).bind(meta_str).bind(end_utc_ms)
            .execute(pool).await.unwrap();
    }

    #[test]
    fn coalesce_phone_sessions_merges_flushes_and_breaks_on_switch_or_screen_off() {
        let t0 = 1_794_092_968_310i64;
        let events = vec![
            RawPhoneSessionChunk {
                kind: "screen_session".into(),
                start_utc_ms: t0,
                end_utc_ms: t0 + 180_000,
                tz_offset_secs: 19_800,
                session_id: Some("s1".into()),
                app: Some("SocialApp".into()),
                closed_reason: Some("flush".into()),
            },
            RawPhoneSessionChunk {
                kind: "screen_session".into(),
                start_utc_ms: t0 + 180_000,
                end_utc_ms: t0 + 3_780_000,
                tz_offset_secs: 19_800,
                session_id: Some("s1".into()),
                app: Some("SocialApp".into()),
                closed_reason: Some("flush".into()),
            },
            RawPhoneSessionChunk {
                kind: "screen_session".into(),
                start_utc_ms: t0 + 3_780_000,
                end_utc_ms: t0 + 5_400_000,
                tz_offset_secs: 19_800,
                session_id: Some("s1".into()),
                app: Some("SocialApp".into()),
                closed_reason: Some("app_switch".into()),
            },
            RawPhoneSessionChunk {
                kind: "screen_session".into(),
                start_utc_ms: t0 + 6_000_000,
                end_utc_ms: t0 + 7_800_000,
                tz_offset_secs: 19_800,
                session_id: Some("s2".into()),
                app: Some("SocialApp".into()),
                closed_reason: Some("flush".into()),
            },
            RawPhoneSessionChunk {
                kind: "screen_state".into(),
                start_utc_ms: t0 + 7_800_000,
                end_utc_ms: t0 + 7_800_000,
                tz_offset_secs: 19_800,
                session_id: None,
                app: None,
                closed_reason: Some("screen_off".into()),
            },
            RawPhoneSessionChunk {
                kind: "screen_session".into(),
                start_utc_ms: t0 + 7_920_000,
                end_utc_ms: t0 + 9_600_000,
                tz_offset_secs: 19_800,
                session_id: Some("s3".into()),
                app: Some("SocialApp".into()),
                closed_reason: Some("app_switch".into()),
            },
            RawPhoneSessionChunk {
                kind: "screen_session".into(),
                start_utc_ms: t0 + 9_600_000,
                end_utc_ms: t0 + 9_610_000,
                tz_offset_secs: 19_800,
                session_id: Some("s4".into()),
                app: Some("Launcher".into()),
                closed_reason: Some("app_switch".into()),
            },
        ];

        let coalesced = coalesce_phone_sessions(&events);
        assert_eq!(coalesced.len(), 4);
        assert_eq!(coalesced[0].session_id, "s1");
        assert_eq!(coalesced[0].start_utc_ms, t0);
        assert_eq!(coalesced[0].end_utc_ms, t0 + 5_400_000);
        assert_eq!(coalesced[0].chunk_count, 3);
        assert_eq!(coalesced[0].closed_reason.as_deref(), Some("app_switch"));
        assert_eq!(coalesced[1].session_id, "s2");
        assert_eq!(coalesced[2].session_id, "s3");
        assert_eq!(coalesced[3].session_id, "s4");
    }

    #[tokio::test]
    async fn fixture_1_idle_screen_sleep_before_and_after_confirmation() {
        let (path, pool, phone_id, laptop_id) = open_test_db_with_devices("fix1").await;
        let items: Vec<StrippedFixtureEvent> = serde_json::from_str(include_str!(
            "../tests/fixtures/idle_sleep_split_night.json"
        ))
        .unwrap();

        for (i, item) in items.iter().enumerate() {
            let dev = if item.source == "laptop" { &laptop_id } else { &phone_id };
            insert_fixture_event(
                &pool,
                i,
                Some(dev),
                &item.source,
                &item.kind,
                item.start_utc_ms,
                item.end_utc_ms,
                item.tz_offset_secs,
                &item.metadata,
            )
            .await;
        }

        // All fixture timestamps shifted -30 days to 2026-11-08 (12:30:00 IST anchor).
        let fixture_now = 1_794_121_200_000i64;
        let before = compute_inferred_sleep_at(&pool, 7, fixture_now).await.unwrap();
        assert_eq!(before.count, 0, "unconfirmed idle_suspected must not auto-count as sleep");
        assert_eq!(before.idle_suspected.len(), 1);
        let blk = &before.idle_suspected[0];
        assert_eq!(blk.status, "pending");
        assert_eq!(blk.app, "SocialApp");
        assert!(blk.charging);
        assert_eq!(blk.app_start_utc_ms, 1_794_092_968_310); // 04:39:28.310 IST
        assert_eq!(blk.start_utc_ms, 1_794_092_968_310 + 15 * 60_000); // 04:54:28.310 IST
        assert_eq!(blk.end_utc_ms, 1_794_112_512_625); // 10:05:12.625 IST

        set_sleep_override(&pool, &blk.block_key, SleepOverrideDecision::Confirmed, None, None)
            .await
            .unwrap();

        let after = compute_inferred_sleep_at(&pool, 7, fixture_now).await.unwrap();
        assert_eq!(after.count, 1);
        assert_eq!(after.idle_suspected[0].status, "confirmed");
        assert_eq!(after.nights[0].wake_day, "2026-11-08");
        assert_eq!(after.nights[0].sleep_start_utc_ms, 1_794_093_868_310); // 04:54:28.310 IST
        assert_eq!(after.nights[0].wake_utc_ms, 1_794_120_151_123); // 12:12:31.123 IST screen_on
        // Net ms = (10:05:12.625 - 04:54:28.310) + (12:12:31.123 - 10:08:54.090)
        //        = 18_644_315 + 7_417_033 = 26_061_348 ms -> 26_061s (7h 14m 21s)
        assert_eq!(after.nights[0].duration_secs, 26_061);

        drop(pool);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn fixture_2_continuous_2h_charging_movie_never_auto_sleeps() {
        let (path, pool, phone_id, _) = open_test_db_with_devices("fix2").await;
        let fixture_now = 1_794_121_200_000i64;
        // 23:30 IST -> 01:30 IST (2h continuous charging movie across 2 flush chunks)
        let start = 1_794_074_400_000i64; // 23:30 IST
        let mid = start + 3_600_000;
        let end = start + 7_200_000; // 01:30 IST
        let fix = [
            ("screen_session", start, mid, serde_json::json!({"app":"VideoApp","session_id":"mov1","closed_reason":"flush"})),
            ("battery_sample", start + 120_000, start + 120_000, serde_json::json!({"battery_pct":45,"is_charging":true})),
            ("screen_session", mid, end, serde_json::json!({"app":"VideoApp","session_id":"mov1","closed_reason":"app_switch"})),
            ("battery_sample", end - 60_000, end - 60_000, serde_json::json!({"battery_pct":85,"is_charging":true})),
            ("screen_state", end + 300_000, end + 300_000, serde_json::json!({"state":"screen_off"})),
            ("screen_state", end + 3_900_000, end + 3_900_000, serde_json::json!({"state":"screen_on"})),
        ];
        for (i, (k, s, e, m)) in fix.iter().enumerate() {
            insert_fixture_event(&pool, i, Some(&phone_id), "phone", k, *s, *e, 19_800, m).await;
        }

        let pending = compute_inferred_sleep_at(&pool, 7, fixture_now).await.unwrap();
        assert_eq!(pending.count, 0, "continuous 2h movie must never auto-promote");
        assert_eq!(pending.idle_suspected.len(), 1);
        assert_eq!(pending.idle_suspected[0].status, "pending");

        set_sleep_override(
            &pool,
            &pending.idle_suspected[0].block_key,
            SleepOverrideDecision::Rejected,
            None,
            None,
        )
        .await
        .unwrap();

        let rejected = compute_inferred_sleep_at(&pool, 7, fixture_now).await.unwrap();
        assert_eq!(rejected.count, 0);
        assert_eq!(rejected.idle_suspected[0].status, "rejected");

        drop(pool);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn fixture_3_screen_off_music_tags_likely_asleep_listens() {
        let (path, pool, phone_id, _) = open_test_db_with_devices("fix3").await;
        let fixture_now = 1_794_121_200_000i64;
        let off = 1_794_074_400_000i64; // 23:30 IST
        let wake = off + 7 * 3_600_000 + 1_800_000; // 07:00 IST (7h 30m)
        insert_fixture_event(
            &pool, 0, Some(&phone_id), "phone", "screen_state", off, off, 19_800,
            &serde_json::json!({"state":"screen_off"}),
        ).await;
        insert_fixture_event(
            &pool, 1, Some(&phone_id), "phone", "screen_state", wake, wake, 19_800,
            &serde_json::json!({"state":"screen_on"}),
        ).await;

        let listen_times = [
            off - 1_200_000, // 23:10 awake
            off + 2_700_000, // 00:15 asleep
            off + 7_200_000, // 01:30 asleep
            off + 11_700_000, // 02:45 asleep
        ];
        for (i, ts) in listen_times.iter().enumerate() {
            insert_fixture_event(
                &pool, 10 + i, None, "listenbrainz", "listen", *ts, *ts, 19_800,
                &serde_json::json!({"track": format!("Track {i}")}),
            ).await;
        }

        let summary = compute_inferred_sleep_at(&pool, 7, fixture_now).await.unwrap();
        assert_eq!(summary.count, 1);
        assert_eq!(summary.nights[0].sleep_start_utc_ms, off);
        assert_eq!(summary.nights[0].wake_utc_ms, wake);
        assert_eq!(summary.nights[0].duration_secs, 7 * 3600 + 30 * 60);

        let excluded = classify_listens_for_sleep(&pool, off - 3_600_000, wake, &summary, false)
            .await
            .unwrap();
        assert_eq!(excluded.len(), 1, "by default asleep listens are excluded");
        assert_eq!(excluded[0].start_utc_ms, listen_times[0]);
        assert!(!excluded[0].likely_asleep);

        let all = classify_listens_for_sleep(&pool, off - 3_600_000, wake, &summary, true)
            .await
            .unwrap();
        assert_eq!(all.len(), 4);
        assert!(!all[0].likely_asleep);
        assert!(all[1].likely_asleep && all[2].likely_asleep && all[3].likely_asleep);

        drop(pool);
        let _ = std::fs::remove_file(&path);
    }
}
