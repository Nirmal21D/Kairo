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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SleepSummaryResponse {
    pub count: usize,
    pub avg_sleep_secs: i64,
    pub disclaimer: String,
    pub nights: Vec<InferredSleepNight>,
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
    let clamped_days = days.clamp(1, 30);
    let now_ms = devices::now_utc_ms();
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
    })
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
}
