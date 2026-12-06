use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sqlx::{FromRow, SqlitePool};
use time::{Date, Duration, OffsetDateTime, UtcOffset};

use crate::devices;

/// Default normal interval between `system_sample` ticks on the laptop agent (15 seconds).
pub const SAMPLE_INTERVAL_SECS: i64 = 15;
pub const SAMPLE_INTERVAL_MS: i64 = SAMPLE_INTERVAL_SECS * 1000;

/// Explicit threshold for an unexplained gap: > 3x the normal 15s sample interval (45 seconds)
/// with no `suspend`/`shutdown`/`agent_stop` explanation.
pub const UNEXPLAINED_GAP_THRESHOLD_MS: i64 = SAMPLE_INTERVAL_MS * 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Debug, FromRow)]
struct CoverageEventRow {
    kind: String,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
    metadata: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputedDayCoverage {
    pub device_id: String,
    pub day: String,
    pub tz_offset_secs: i32,
    pub observed_secs: i64,
    pub asleep_secs: i64,
    pub agent_stopped_secs: i64,
    pub missing_secs: i64,
    pub event_count: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OffKind {
    DeviceOff,
    AgentStopped,
}

#[derive(Debug, Clone, Copy)]
struct OpenOff {
    start_ms: i64,
    kind: OffKind,
}

/// Rebuilds the entire `coverage` cache table from `events` atomically and idempotently.
pub async fn rebuild_all(pool: &SqlitePool) -> Result<usize, sqlx::Error> {
    rebuild_all_at(pool, devices::now_utc_ms()).await
}

/// Rebuilds the `coverage` cache for a single device from its `events`.
pub async fn rebuild_for_device(
    pool: &SqlitePool,
    device_id: &str,
    now_utc_ms: i64,
) -> Result<usize, sqlx::Error> {
    let rows = compute_device_coverage(pool, device_id, now_utc_ms).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM coverage WHERE device_id = ?;")
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
    let count = insert_coverage_rows(&mut tx, &rows, now_utc_ms).await?;
    tx.commit().await?;
    Ok(count)
}

pub async fn rebuild_all_at(pool: &SqlitePool, now_utc_ms: i64) -> Result<usize, sqlx::Error> {
    let device_ids: Vec<(String,)> =
        sqlx::query_as("SELECT id FROM devices ORDER BY created_at_utc_ms ASC;")
            .fetch_all(pool)
            .await?;

    let mut all_rows = Vec::new();
    for (device_id,) in &device_ids {
        let mut rows = compute_device_coverage(pool, device_id, now_utc_ms).await?;
        all_rows.append(&mut rows);
    }

    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM coverage;")
        .execute(&mut *tx)
        .await?;
    let count = insert_coverage_rows(&mut tx, &all_rows, now_utc_ms).await?;
    tx.commit().await?;
    Ok(count)
}

async fn insert_coverage_rows(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    rows: &[ComputedDayCoverage],
    updated_at_utc_ms: i64,
) -> Result<usize, sqlx::Error> {
    for row in rows {
        sqlx::query(
            "INSERT INTO coverage (
                device_id, day, tz_offset_secs, observed_secs, asleep_secs,
                agent_stopped_secs, missing_secs, event_count, updated_at_utc_ms
             )
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?);",
        )
        .bind(&row.device_id)
        .bind(&row.day)
        .bind(row.tz_offset_secs)
        .bind(row.observed_secs)
        .bind(row.asleep_secs)
        .bind(row.agent_stopped_secs)
        .bind(row.missing_secs)
        .bind(row.event_count)
        .bind(updated_at_utc_ms)
        .execute(&mut **tx)
        .await?;
    }
    Ok(rows.len())
}

async fn compute_device_coverage(
    pool: &SqlitePool,
    device_id: &str,
    now_utc_ms: i64,
) -> Result<Vec<ComputedDayCoverage>, sqlx::Error> {
    let events = sqlx::query_as::<_, CoverageEventRow>(
        "SELECT kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata
         FROM events
         WHERE device_id = ?
         ORDER BY start_utc_ms ASC, COALESCE(seq, 0) ASC, id ASC;",
    )
    .bind(device_id)
    .fetch_all(pool)
    .await?;

    if events.is_empty() {
        return Ok(Vec::new());
    }

    let mut observed_raw: Vec<Interval> = Vec::new();
    let mut asleep_raw: Vec<Interval> = Vec::new();
    let mut stopped_raw: Vec<Interval> = Vec::new();
    let mut day_tz: BTreeMap<Date, i32> = BTreeMap::new();
    let mut day_counts: BTreeMap<Date, i64> = BTreeMap::new();

    let mut last_sample_ms: Option<i64> = None;
    let mut open_off: Option<OpenOff> = None;

    for ev in &events {
        let offset = UtcOffset::from_whole_seconds(ev.tz_offset_secs).unwrap_or(UtcOffset::UTC);
        if let Some(d_start) = local_date(ev.start_utc_ms, offset) {
            day_tz.entry(d_start).or_insert(ev.tz_offset_secs);
            *day_counts.entry(d_start).or_insert(0) += 1;
        }
        if let Some(d_end) = local_date(ev.end_utc_ms, offset) {
            day_tz.entry(d_end).or_insert(ev.tz_offset_secs);
        }

        match ev.kind.as_str() {
            "app_focus" | "screen_session" => {
                if ev.end_utc_ms > ev.start_utc_ms {
                    observed_raw.push(Interval {
                        start_ms: ev.start_utc_ms,
                        end_ms: ev.end_utc_ms,
                    });
                }
            }
            "system_sample" => {
                let t = ev.start_utc_ms;
                match last_sample_ms {
                    Some(prev) if t >= prev && (t - prev) <= UNEXPLAINED_GAP_THRESHOLD_MS => {
                        observed_raw.push(Interval {
                            start_ms: prev,
                            end_ms: t,
                        });
                    }
                    _ => {
                        // Isolated sample covers one sample interval.
                        observed_raw.push(Interval {
                            start_ms: t.saturating_sub(SAMPLE_INTERVAL_MS),
                            end_ms: t,
                        });
                    }
                }
                last_sample_ms = Some(t);
            }
            "device_lifecycle" => {
                let state = serde_json::from_str::<Value>(&ev.metadata)
                    .ok()
                    .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_owned));

                match state.as_deref() {
                    Some("suspend") | Some("shutdown") => {
                        match open_off {
                            None => {
                                open_off = Some(OpenOff {
                                    start_ms: ev.start_utc_ms,
                                    kind: OffKind::DeviceOff,
                                });
                            }
                            Some(ref mut off) => {
                                // OS suspend/shutdown upgrades any prior agent_stop to device asleep/off.
                                off.kind = OffKind::DeviceOff;
                            }
                        }
                        last_sample_ms = None;
                    }
                    Some("agent_stop") => {
                        if open_off.is_none() {
                            open_off = Some(OpenOff {
                                start_ms: ev.start_utc_ms,
                                kind: OffKind::AgentStopped,
                            });
                        }
                        last_sample_ms = None;
                    }
                    Some("resume") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            asleep_raw.push(Interval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        last_sample_ms = Some(ev.start_utc_ms);
                    }
                    Some("boot") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            asleep_raw.push(Interval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        // OS is up from boot until the user logs in and agent_start fires.
                        open_off = Some(OpenOff {
                            start_ms: ev.start_utc_ms,
                            kind: OffKind::AgentStopped,
                        });
                        last_sample_ms = Some(ev.start_utc_ms);
                    }
                    Some("agent_start") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            let target = match off.kind {
                                OffKind::DeviceOff => &mut asleep_raw,
                                OffKind::AgentStopped => &mut stopped_raw,
                            };
                            target.push(Interval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        last_sample_ms = Some(ev.start_utc_ms);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // If the device is currently suspended/stopped up to `now_utc_ms`, classify the open tail.
    if let Some(off) = open_off
        && now_utc_ms > off.start_ms
    {
        let fallback_tz = *day_tz.values().next_back().unwrap_or(&0);
        let target = match off.kind {
            OffKind::DeviceOff => &mut asleep_raw,
            OffKind::AgentStopped => &mut stopped_raw,
        };
        target.push(Interval {
            start_ms: off.start_ms,
            end_ms: now_utc_ms,
        });
        add_spanned_dates(&mut day_tz, off.start_ms, now_utc_ms, fallback_tz);
    }

    let observed_merged = merge_intervals(observed_raw);
    let asleep_merged = merge_intervals(asleep_raw);
    let stopped_merged = merge_intervals(stopped_raw);

    let all_days: BTreeSet<Date> = day_tz.keys().copied().collect();
    let mut result = Vec::new();

    for day in all_days {
        let tz_secs = day_tz[&day];
        let offset = UtcOffset::from_whole_seconds(tz_secs).unwrap_or(UtcOffset::UTC);
        let Some((day_start_ms, day_end_ms)) = local_day_bounds_utc_ms(day, offset) else {
            continue;
        };

        let eval_end_ms = day_end_ms.min(now_utc_ms);
        if eval_end_ms <= day_start_ms {
            continue;
        }

        let span_secs = (eval_end_ms - day_start_ms) / 1000;
        let obs_in_day = clip_intervals(&observed_merged, day_start_ms, eval_end_ms);
        let asleep_in_day = clip_intervals(&asleep_merged, day_start_ms, eval_end_ms);
        let stopped_in_day = clip_intervals(&stopped_merged, day_start_ms, eval_end_ms);

        // Priority order: observed > device asleep/off > agent not running > missing.
        let asleep_net = subtract_intervals(&asleep_in_day, &obs_in_day);
        let stopped_minus_obs = subtract_intervals(&stopped_in_day, &obs_in_day);
        let stopped_net = subtract_intervals(&stopped_minus_obs, &asleep_net);

        let observed_secs = (total_ms(&obs_in_day) / 1000).min(span_secs);
        let asleep_secs =
            (total_ms(&asleep_net) / 1000).min(span_secs.saturating_sub(observed_secs));
        let agent_stopped_secs = (total_ms(&stopped_net) / 1000).min(
            span_secs
                .saturating_sub(observed_secs)
                .saturating_sub(asleep_secs),
        );
        let missing_secs = span_secs
            .saturating_sub(observed_secs)
            .saturating_sub(asleep_secs)
            .saturating_sub(agent_stopped_secs);

        result.push(ComputedDayCoverage {
            device_id: device_id.to_owned(),
            day: day.to_string(),
            tz_offset_secs: tz_secs,
            observed_secs,
            asleep_secs,
            agent_stopped_secs,
            missing_secs,
            event_count: *day_counts.get(&day).unwrap_or(&0),
        });
    }

    Ok(result)
}

fn add_spanned_dates(
    day_tz: &mut BTreeMap<Date, i32>,
    start_ms: i64,
    end_ms: i64,
    tz_offset_secs: i32,
) {
    let offset = UtcOffset::from_whole_seconds(tz_offset_secs).unwrap_or(UtcOffset::UTC);
    let (Some(mut d), Some(end_d)) = (local_date(start_ms, offset), local_date(end_ms, offset)) else {
        return;
    };
    while d <= end_d {
        day_tz.entry(d).or_insert(tz_offset_secs);
        let Some(next) = d.next_day() else {
            break;
        };
        d = next;
    }
}

fn local_date(utc_ms: i64, offset: UtcOffset) -> Option<Date> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(utc_ms) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(offset).date())
}

fn local_day_bounds_utc_ms(day: Date, offset: UtcOffset) -> Option<(i64, i64)> {
    let start = day.midnight().assume_offset(offset);
    let end = (day + Duration::days(1)).midnight().assume_offset(offset);
    let start_ms = (start.unix_timestamp_nanos() / 1_000_000) as i64;
    let end_ms = (end.unix_timestamp_nanos() / 1_000_000) as i64;
    Some((start_ms, end_ms))
}

pub fn merge_intervals(mut intervals: Vec<Interval>) -> Vec<Interval> {
    intervals.retain(|iv| iv.end_ms > iv.start_ms);
    if intervals.is_empty() {
        return intervals;
    }
    intervals.sort_by_key(|iv| (iv.start_ms, iv.end_ms));
    let mut merged = vec![intervals[0]];
    for iv in intervals.into_iter().skip(1) {
        let last = merged.last_mut().unwrap();
        if iv.start_ms <= last.end_ms {
            last.end_ms = last.end_ms.max(iv.end_ms);
        } else {
            merged.push(iv);
        }
    }
    merged
}

fn clip_intervals(intervals: &[Interval], start_ms: i64, end_ms: i64) -> Vec<Interval> {
    let mut out = Vec::new();
    for iv in intervals {
        let s = iv.start_ms.max(start_ms);
        let e = iv.end_ms.min(end_ms);
        if e > s {
            out.push(Interval {
                start_ms: s,
                end_ms: e,
            });
        }
    }
    merge_intervals(out)
}

fn subtract_intervals(base: &[Interval], subtract: &[Interval]) -> Vec<Interval> {
    let mut result = base.to_vec();
    for sub in subtract {
        let mut next = Vec::with_capacity(result.len());
        for iv in result {
            if sub.end_ms <= iv.start_ms || sub.start_ms >= iv.end_ms {
                next.push(iv);
            } else {
                if sub.start_ms > iv.start_ms {
                    next.push(Interval {
                        start_ms: iv.start_ms,
                        end_ms: sub.start_ms,
                    });
                }
                if sub.end_ms < iv.end_ms {
                    next.push(Interval {
                        start_ms: sub.end_ms,
                        end_ms: iv.end_ms,
                    });
                }
            }
        }
        result = next;
    }
    result
}

fn total_ms(intervals: &[Interval]) -> i64 {
    intervals.iter().map(|iv| iv.end_ms - iv.start_ms).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, devices};
    use telemetry_core::DeviceKind;

    async fn insert_event(
        pool: &SqlitePool,
        raw_id: &str,
        ev_id: &str,
        dev_id: &str,
        seq: i64,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
        tz_offset_secs: i32,
        metadata: &str,
    ) {
        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload)
             VALUES (?, ?, 'ep1', ?, 'laptop', ?, '{}');",
        )
        .bind(raw_id)
        .bind(dev_id)
        .bind(seq)
        .bind(start_ms)
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms)
             VALUES (?, ?, ?, 'ep1', ?, 'laptop', ?, ?, ?, ?, ?, ?);",
        )
        .bind(ev_id)
        .bind(raw_id)
        .bind(dev_id)
        .bind(seq)
        .bind(kind)
        .bind(start_ms)
        .bind(end_ms)
        .bind(tz_offset_secs)
        .bind(metadata)
        .bind(start_ms)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn rebuild_coverage_splits_sleep_across_midnight_and_exposes_crash_gaps_idempotently() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_coverage_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let dev = devices::create_device(&pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();

        // Use UTC (tz = 0) for crystal-clear day boundary timestamps.
        // Day 1: 2026-12-01 (midnight = 1_796_083_200_000 ms)
        // Day 2: 2026-12-02 (midnight = 1_796_169_600_000 ms)
        // Day 3: 2026-12-03 (midnight = 1_796_256_000_000 ms)
        let d1 = Date::from_calendar_date(2026, time::Month::December, 1).unwrap();
        let d2 = Date::from_calendar_date(2026, time::Month::December, 2).unwrap();
        let (d1_start, _) = local_day_bounds_utc_ms(d1, UtcOffset::UTC).unwrap();
        let (d2_start, d2_end) = local_day_bounds_utc_ms(d2, UtcOffset::UTC).unwrap();

        // Day 1:
        // - Observed active app focus from 22:00 to 23:00 (3600s)
        // - Sleep (suspend) at 23:00 Day 1 -> resume at 07:00 Day 2 (1h on Day 1, 7h on Day 2)
        let d1_22 = d1_start + 22 * 3600 * 1000;
        let d1_23 = d1_start + 23 * 3600 * 1000;
        let d2_07 = d2_start + 7 * 3600 * 1000;

        insert_event(
            &pool,
            "r1",
            "e1",
            &dev.id,
            1,
            "app_focus",
            d1_22,
            d1_23,
            0,
            "{\"app\":\"code.exe\"}",
        )
        .await;
        insert_event(
            &pool,
            "r2",
            "e2",
            &dev.id,
            2,
            "device_lifecycle",
            d1_23,
            d1_23,
            0,
            "{\"state\":\"suspend\"}",
        )
        .await;
        insert_event(
            &pool,
            "r3",
            "e3",
            &dev.id,
            3,
            "device_lifecycle",
            d2_07,
            d2_07,
            0,
            "{\"state\":\"resume\"}",
        )
        .await;

        // Day 2:
        // - After waking at 07:00, sample ticks at 07:00:00 and 07:00:15 (15s observed)
        // - Then agent CRASHES at 07:00:15 (no agent_stop/suspend!)
        // - Restarts at 09:00:00 (`agent_start`) and runs app_focus 09:00..10:00 (3600s observed)
        //   -> 07:00:15..09:00:00 is an UNEXPLAINED crash gap (> 45s with no lifecycle explanation)!
        insert_event(
            &pool,
            "r4",
            "e4",
            &dev.id,
            4,
            "system_sample",
            d2_07,
            d2_07,
            0,
            "{}",
        )
        .await;
        insert_event(
            &pool,
            "r5",
            "e5",
            &dev.id,
            5,
            "system_sample",
            d2_07 + 15_000,
            d2_07 + 15_000,
            0,
            "{}",
        )
        .await;
        let d2_09 = d2_start + 9 * 3600 * 1000;
        let d2_10 = d2_start + 10 * 3600 * 1000;
        insert_event(
            &pool,
            "r6",
            "e6",
            &dev.id,
            6,
            "device_lifecycle",
            d2_09,
            d2_09,
            0,
            "{\"state\":\"agent_start\"}",
        )
        .await;
        insert_event(
            &pool,
            "r7",
            "e7",
            &dev.id,
            7,
            "app_focus",
            d2_09,
            d2_10,
            0,
            "{\"app\":\"brave.exe\"}",
        )
        .await;

        // Evaluate after Day 2 has fully elapsed (now = d2_end + 1000).
        let now = d2_end + 1000;
        let n1 = rebuild_all_at(&pool, now).await.unwrap();
        assert_eq!(n1, 2);

        // Rebuild a second time to prove idempotency.
        let n2 = rebuild_all_at(&pool, now).await.unwrap();
        assert_eq!(n2, 2);

        let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT day, observed_secs, asleep_secs, missing_secs FROM coverage ORDER BY day ASC;",
        )
        .fetch_all(&pool)
        .await
        .unwrap();

        assert_eq!(rows.len(), 2);
        // Day 1: 3600s observed (22:00..23:00), 3600s asleep (23:00..24:00), rest missing (79200s)
        assert_eq!(rows[0].0, "2026-12-01");
        assert_eq!(rows[0].1, 3600);
        assert_eq!(rows[0].2, 3600);
        assert_eq!(rows[0].3, 86400 - 7200);

        // Day 2: 3615s observed (15s sample + 3600s app_focus), 25200s asleep (00:00..07:00),
        //        rest missing (includes the 07:00:15..09:00:00 crash gap + 10:00..24:00)
        assert_eq!(rows[1].0, "2026-12-02");
        assert_eq!(rows[1].1, 3615);
        assert_eq!(rows[1].2, 25200);
        assert_eq!(rows[1].3, 86400 - 3615 - 25200);
        assert_eq!(rows[1].1 + rows[1].2 + rows[1].3, 86400);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn separates_device_asleep_off_from_agent_not_running() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_coverage_agent_stopped_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let dev = devices::create_device(&pool, "g15", DeviceKind::Laptop)
            .await
            .unwrap();

        let d = Date::from_calendar_date(2026, time::Month::December, 3).unwrap();
        let (d_start, d_end) = local_day_bounds_utc_ms(d, UtcOffset::UTC).unwrap();

        // 01:00..03:00 (2h): agent_stop (clean_exit) -> agent_start while OS stayed up => agent not running
        let t1 = d_start + 3600 * 1000;
        let t2 = d_start + 3 * 3600 * 1000;
        insert_event(
            &pool,
            "r1",
            "e1",
            &dev.id,
            1,
            "device_lifecycle",
            t1,
            t1,
            0,
            "{\"state\":\"agent_stop\",\"reason\":\"clean_exit\"}",
        )
        .await;
        insert_event(
            &pool,
            "r2",
            "e2",
            &dev.id,
            2,
            "device_lifecycle",
            t2,
            t2,
            0,
            "{\"state\":\"agent_start\"}",
        )
        .await;

        // 04:00..07:00 (3h): suspend -> resume => device asleep/off
        let t3 = d_start + 4 * 3600 * 1000;
        let t4 = d_start + 7 * 3600 * 1000;
        insert_event(
            &pool,
            "r3",
            "e3",
            &dev.id,
            3,
            "device_lifecycle",
            t3,
            t3,
            0,
            "{\"state\":\"suspend\"}",
        )
        .await;
        insert_event(
            &pool,
            "r4",
            "e4",
            &dev.id,
            4,
            "device_lifecycle",
            t4,
            t4,
            0,
            "{\"state\":\"resume\"}",
        )
        .await;

        // 08:00..12:00 (4h): shutdown -> boot at 12:00, then 60s before user logon (agent_start at 12:01)
        let t5 = d_start + 8 * 3600 * 1000;
        let t6 = d_start + 12 * 3600 * 1000;
        let t7 = t6 + 60_000;
        insert_event(
            &pool,
            "r5",
            "e5",
            &dev.id,
            5,
            "device_lifecycle",
            t5,
            t5,
            0,
            "{\"state\":\"shutdown\",\"reason\":\"os_shutdown\"}",
        )
        .await;
        insert_event(
            &pool,
            "r6",
            "e6",
            &dev.id,
            6,
            "device_lifecycle",
            t6,
            t6,
            0,
            "{\"state\":\"boot\",\"reason\":\"os_uptime\"}",
        )
        .await;
        insert_event(
            &pool,
            "r7",
            "e7",
            &dev.id,
            7,
            "device_lifecycle",
            t7,
            t7,
            0,
            "{\"state\":\"agent_start\"}",
        )
        .await;

        rebuild_all_at(&pool, d_end + 1000).await.unwrap();
        let (observed, asleep, agent_stopped, missing): (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT observed_secs, asleep_secs, agent_stopped_secs, missing_secs
             FROM coverage WHERE day = '2026-12-03';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(observed, 0);
        // 3h suspend + 4h shutdown->boot = 7h device asleep/off
        assert_eq!(asleep, 7 * 3600);
        // 2h agent_stop->agent_start + 60s boot->agent_start (login wait)
        assert_eq!(agent_stopped, 2 * 3600 + 60);
        assert_eq!(observed + asleep + agent_stopped + missing, 86400);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
