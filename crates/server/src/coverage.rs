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

/// Noise threshold: gaps shorter than 2 seconds (e.g. 474ms between a `system_sample` and
/// `suspend`) are absorbed instead of emitted as noisy sub-2s `missing` intervals.
pub const MIN_MISSING_GAP_MS: i64 = 2_000;

/// Phone coverage threshold before a missing sync/checkpoint becomes an unexplained gap (12 hours).
pub const PHONE_PENDING_SYNC_THRESHOLD_MS: i64 = 12 * 3600 * 1000;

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
    pub paused_secs: i64,
    pub agent_stopped_secs: i64,
    pub missing_secs: i64,
    pub event_count: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageCategory {
    Observed,
    DeviceAsleepOrOff,
    Paused,
    AgentNotRunning,
    Pending,
    Missing,
}

impl CoverageCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::DeviceAsleepOrOff => "device asleep/off",
            Self::Paused => "paused",
            Self::AgentNotRunning => "agent not running",
            Self::Pending => "pending",
            Self::Missing => "missing",
        }
    }

    pub fn label_for_device(self, device_kind: &str) -> &'static str {
        if device_kind == "phone" && self == Self::DeviceAsleepOrOff {
            "standby"
        } else {
            self.label()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainedSegment {
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub category: CoverageCategory,
    pub start_event: String,
    pub end_event: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainedDayCoverage {
    pub summary: ComputedDayCoverage,
    pub device_name: String,
    pub device_kind: String,
    pub device_created_at_utc_ms: i64,
    pub first_event_utc_ms: i64,
    pub window_start_utc_ms: i64,
    pub window_end_utc_ms: i64,
    pub pending_secs: i64,
    pub segments: Vec<ExplainedSegment>,
}

#[derive(Debug, Clone)]
struct LabeledInterval {
    start_ms: i64,
    end_ms: i64,
    start_label: String,
    end_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OffKind {
    DeviceOff,
    Paused,
    AgentStopped,
}

#[derive(Debug, Clone)]
struct OpenOff {
    start_ms: i64,
    kind: OffKind,
    start_label: String,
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
    let rows: Vec<ComputedDayCoverage> = explain_device_coverage(pool, device_id, now_utc_ms)
        .await?
        .into_iter()
        .map(|d| d.summary)
        .collect();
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
        let rows = explain_device_coverage(pool, device_id, now_utc_ms).await?;
        all_rows.extend(rows.into_iter().map(|d| d.summary));
    }

    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM coverage;")
        .execute(&mut *tx)
        .await?;
    let count = insert_coverage_rows(&mut tx, &all_rows, now_utc_ms).await?;
    tx.commit().await?;
    Ok(count)
}

/// Computes explained per-day intervals matching optional device (`id` or `name`) and local `day` filters.
pub async fn explain_filtered(
    pool: &SqlitePool,
    device_filter: Option<&str>,
    day_filter: Option<&str>,
    now_utc_ms: i64,
) -> Result<Vec<ExplainedDayCoverage>, sqlx::Error> {
    let devices: Vec<(String,)> = if let Some(target) =
        device_filter.map(str::trim).filter(|s| !s.is_empty())
    {
        sqlx::query_as(
            "SELECT id FROM devices WHERE id = ? OR name = ? ORDER BY created_at_utc_ms ASC;",
        )
        .bind(target)
        .bind(target)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as("SELECT id FROM devices ORDER BY created_at_utc_ms ASC;")
            .fetch_all(pool)
            .await?
    };

    let clean_day = day_filter.map(str::trim).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    for (device_id,) in &devices {
        for day_cov in explain_device_coverage(pool, device_id, now_utc_ms).await? {
            if let Some(target_day) = clean_day
                && day_cov.summary.day != target_day
            {
                continue;
            }
            out.push(day_cov);
        }
    }
    Ok(out)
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
                paused_secs, agent_stopped_secs, missing_secs, event_count, updated_at_utc_ms
             )
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
        )
        .bind(&row.device_id)
        .bind(&row.day)
        .bind(row.tz_offset_secs)
        .bind(row.observed_secs)
        .bind(row.asleep_secs)
        .bind(row.paused_secs)
        .bind(row.agent_stopped_secs)
        .bind(row.missing_secs)
        .bind(row.event_count)
        .bind(updated_at_utc_ms)
        .execute(&mut **tx)
        .await?;
    }
    Ok(rows.len())
}

fn format_event_label(ev: &CoverageEventRow) -> String {
    let meta = serde_json::from_str::<Value>(&ev.metadata).ok();
    match ev.kind.as_str() {
        "device_lifecycle" => {
            let state = meta
                .as_ref()
                .and_then(|v| v.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let reason = meta
                .as_ref()
                .and_then(|v| v.get("reason"))
                .and_then(Value::as_str);
            let gap_secs = meta
                .as_ref()
                .and_then(|v| v.get("gap_secs"))
                .and_then(Value::as_i64);
            match (reason, gap_secs) {
                (Some(r), _) => format!("device_lifecycle({state}:{r})"),
                (None, Some(g)) => format!("device_lifecycle({state}, gap_secs={g})"),
                (None, None) => format!("device_lifecycle({state})"),
            }
        }
        "app_focus" => {
            let app = meta
                .as_ref()
                .and_then(|v| v.get("app"))
                .and_then(Value::as_str)
                .unwrap_or("app");
            let reason = meta
                .as_ref()
                .and_then(|v| v.get("closed_reason"))
                .and_then(Value::as_str);
            match reason {
                Some(r) => format!("app_focus({app}, {r})"),
                None => format!("app_focus({app})"),
            }
        }
        "usage_checkpoint" => {
            let trigger = meta
                .as_ref()
                .and_then(|v| v.get("trigger"))
                .and_then(Value::as_str)
                .unwrap_or("query");
            format!("usage_checkpoint({trigger})")
        }
        "screen_state" => {
            let state = meta
                .as_ref()
                .and_then(|v| v.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            format!("screen_state({state})")
        }
        "screen_session" => {
            let pkg = meta
                .as_ref()
                .and_then(|v| v.get("package"))
                .and_then(Value::as_str)
                .or_else(|| meta.as_ref().and_then(|v| v.get("app")).and_then(Value::as_str))
                .unwrap_or("app");
            format!("screen_session({pkg})")
        }
        other => other.to_owned(),
    }
}

async fn explain_device_coverage(
    pool: &SqlitePool,
    device_id: &str,
    now_utc_ms: i64,
) -> Result<Vec<ExplainedDayCoverage>, sqlx::Error> {
    let dev_row: Option<(String, String, i64)> =
        sqlx::query_as("SELECT name, kind, created_at_utc_ms FROM devices WHERE id = ?;")
            .bind(device_id)
            .fetch_optional(pool)
            .await?;
    let Some((device_name, device_kind, device_created_at_utc_ms)) = dev_row else {
        return Ok(Vec::new());
    };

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

    if device_kind == "phone" {
        return Ok(explain_phone_coverage(
            device_id,
            &device_name,
            &device_kind,
            device_created_at_utc_ms,
            &events,
            now_utc_ms,
        ));
    }

    let first_event_utc_ms = events[0].start_utc_ms;
    // Coverage starts at the device's first event or registration timestamp, whichever is later.
    let eval_start_base_ms = first_event_utc_ms.max(device_created_at_utc_ms);

    let mut observed_raw: Vec<LabeledInterval> = Vec::new();
    let mut asleep_raw: Vec<LabeledInterval> = Vec::new();
    let mut paused_raw: Vec<LabeledInterval> = Vec::new();
    let mut stopped_raw: Vec<LabeledInterval> = Vec::new();
    let mut day_tz: BTreeMap<Date, i32> = BTreeMap::new();
    let mut day_counts: BTreeMap<Date, i64> = BTreeMap::new();

    let mut last_sample: Option<(i64, String)> = None;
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

        let label = format_event_label(ev);

        match ev.kind.as_str() {
            "app_focus" | "screen_session" => {
                if ev.end_utc_ms > ev.start_utc_ms {
                    observed_raw.push(LabeledInterval {
                        start_ms: ev.start_utc_ms,
                        end_ms: ev.end_utc_ms,
                        start_label: label.clone(),
                        end_label: label,
                    });
                }
            }
            "system_sample" => {
                // While suspended/shut down before resume/boot arrives, a stray tick right at wake
                // must not claim a backward 15s window inside the asleep/off interval.
                if open_off.is_none() {
                    let t = ev.start_utc_ms;
                    match &last_sample {
                        Some((prev, prev_label))
                            if t >= *prev && (t - *prev) <= UNEXPLAINED_GAP_THRESHOLD_MS =>
                        {
                            observed_raw.push(LabeledInterval {
                                start_ms: *prev,
                                end_ms: t,
                                start_label: prev_label.clone(),
                                end_label: label.clone(),
                            });
                        }
                        _ => {
                            observed_raw.push(LabeledInterval {
                                start_ms: t.saturating_sub(SAMPLE_INTERVAL_MS),
                                end_ms: t,
                                start_label: "system_sample(15s window)".to_owned(),
                                end_label: label.clone(),
                            });
                        }
                    }
                    last_sample = Some((t, label));
                }
            }
            "device_lifecycle" => {
                let meta = serde_json::from_str::<Value>(&ev.metadata).ok();
                let state = meta
                    .as_ref()
                    .and_then(|v| v.get("state"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let reason = meta
                    .as_ref()
                    .and_then(|v| v.get("reason"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);

                match state.as_deref() {
                    Some("suspend") | Some("shutdown") => {
                        if let Some((prev, prev_label)) = last_sample.take()
                            && ev.start_utc_ms > prev
                            && (ev.start_utc_ms - prev) <= SAMPLE_INTERVAL_MS
                        {
                            observed_raw.push(LabeledInterval {
                                start_ms: prev,
                                end_ms: ev.start_utc_ms,
                                start_label: prev_label,
                                end_label: label.clone(),
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                prev,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        match open_off {
                            None => {
                                open_off = Some(OpenOff {
                                    start_ms: ev.start_utc_ms,
                                    kind: OffKind::DeviceOff,
                                    start_label: label,
                                });
                            }
                            Some(ref mut off) => {
                                off.kind = OffKind::DeviceOff;
                            }
                        }
                    }
                    Some("agent_stop") => {
                        if let Some((prev, prev_label)) = last_sample.take()
                            && ev.start_utc_ms > prev
                            && (ev.start_utc_ms - prev) <= SAMPLE_INTERVAL_MS
                        {
                            observed_raw.push(LabeledInterval {
                                start_ms: prev,
                                end_ms: ev.start_utc_ms,
                                start_label: prev_label,
                                end_label: label.clone(),
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                prev,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        if open_off.is_none() {
                            let kind = if reason.as_deref() == Some("paused") {
                                OffKind::Paused
                            } else {
                                OffKind::AgentStopped
                            };
                            open_off = Some(OpenOff {
                                start_ms: ev.start_utc_ms,
                                kind,
                                start_label: label,
                            });
                        }
                    }
                    Some("resume") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            asleep_raw.push(LabeledInterval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                                start_label: off.start_label,
                                end_label: label.clone(),
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        last_sample = Some((ev.start_utc_ms, label));
                    }
                    Some("boot") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            asleep_raw.push(LabeledInterval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                                start_label: off.start_label,
                                end_label: label.clone(),
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        open_off = Some(OpenOff {
                            start_ms: ev.start_utc_ms,
                            kind: OffKind::AgentStopped,
                            start_label: label.clone(),
                        });
                        last_sample = Some((ev.start_utc_ms, label));
                    }
                    Some("agent_start") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            let target = match off.kind {
                                OffKind::DeviceOff => &mut asleep_raw,
                                OffKind::Paused => &mut paused_raw,
                                OffKind::AgentStopped => &mut stopped_raw,
                            };
                            target.push(LabeledInterval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                                start_label: off.start_label,
                                end_label: label.clone(),
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                        last_sample = Some((ev.start_utc_ms, label));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if let Some(off) = open_off
        && now_utc_ms > off.start_ms
    {
        let fallback_tz = *day_tz.values().next_back().unwrap_or(&0);
        let (target, end_label) = match off.kind {
            OffKind::DeviceOff => (&mut asleep_raw, "now (device asleep/off)".to_owned()),
            OffKind::Paused => (&mut paused_raw, "now (paused)".to_owned()),
            OffKind::AgentStopped => (&mut stopped_raw, "now (agent not running)".to_owned()),
        };
        target.push(LabeledInterval {
            start_ms: off.start_ms,
            end_ms: now_utc_ms,
            start_label: off.start_label,
            end_label,
        });
        add_spanned_dates(&mut day_tz, off.start_ms, now_utc_ms, fallback_tz);
    }

    // Ensure the anchor day itself is included even if pre-registration events landed earlier.
    let anchor_tz = *day_tz.values().next().unwrap_or(&0);
    let anchor_offset = UtcOffset::from_whole_seconds(anchor_tz).unwrap_or(UtcOffset::UTC);
    if let Some(anchor_day) = local_date(eval_start_base_ms, anchor_offset) {
        day_tz.entry(anchor_day).or_insert(anchor_tz);
    }

    let observed_merged = merge_labeled_intervals(observed_raw);
    let asleep_merged = merge_labeled_intervals(asleep_raw);
    let paused_merged = merge_labeled_intervals(paused_raw);
    let stopped_merged = merge_labeled_intervals(stopped_raw);

    let all_days: BTreeSet<Date> = day_tz.keys().copied().collect();
    let mut result = Vec::new();

    for day in all_days {
        let tz_secs = day_tz[&day];
        let offset = UtcOffset::from_whole_seconds(tz_secs).unwrap_or(UtcOffset::UTC);
        let Some((day_start_ms, day_end_ms)) = local_day_bounds_utc_ms(day, offset) else {
            continue;
        };

        let window_start_utc_ms = day_start_ms.max(eval_start_base_ms);
        let window_end_utc_ms = day_end_ms.min(now_utc_ms);
        if window_end_utc_ms <= window_start_utc_ms {
            continue;
        }

        let span_secs = (window_end_utc_ms - window_start_utc_ms) / 1000;
        let obs_in_day =
            clip_labeled_intervals(&observed_merged, window_start_utc_ms, window_end_utc_ms);
        let asleep_in_day =
            clip_labeled_intervals(&asleep_merged, window_start_utc_ms, window_end_utc_ms);
        let paused_in_day =
            clip_labeled_intervals(&paused_merged, window_start_utc_ms, window_end_utc_ms);
        let stopped_in_day =
            clip_labeled_intervals(&stopped_merged, window_start_utc_ms, window_end_utc_ms);

        let obs_spans = to_intervals(&obs_in_day);
        let asleep_net = subtract_labeled_intervals(&asleep_in_day, &obs_spans);
        let asleep_spans = to_intervals(&asleep_net);
        let paused_minus_obs = subtract_labeled_intervals(&paused_in_day, &obs_spans);
        let paused_net = subtract_labeled_intervals(&paused_minus_obs, &asleep_spans);
        let paused_spans = to_intervals(&paused_net);
        let stopped_minus_obs = subtract_labeled_intervals(&stopped_in_day, &obs_spans);
        let stopped_minus_asleep = subtract_labeled_intervals(&stopped_minus_obs, &asleep_spans);
        let stopped_net = subtract_labeled_intervals(&stopped_minus_asleep, &paused_spans);

        let is_live_tail = window_end_utc_ms == now_utc_ms && window_end_utc_ms < day_end_ms;
        let segments = build_explained_segments(
            &obs_in_day,
            &asleep_net,
            &paused_net,
            &stopped_net,
            window_start_utc_ms,
            window_end_utc_ms,
            is_live_tail,
            UNEXPLAINED_GAP_THRESHOLD_MS,
        );

        let (
            observed_secs,
            asleep_secs,
            paused_secs,
            agent_stopped_secs,
            pending_secs,
            missing_secs,
        ) = summarize_segment_durations(span_secs, &segments);

        result.push(ExplainedDayCoverage {
            summary: ComputedDayCoverage {
                device_id: device_id.to_owned(),
                day: day.to_string(),
                tz_offset_secs: tz_secs,
                observed_secs,
                asleep_secs,
                paused_secs,
                agent_stopped_secs,
                missing_secs,
                event_count: *day_counts.get(&day).unwrap_or(&0),
            },
            device_name: device_name.clone(),
            device_kind: device_kind.clone(),
            device_created_at_utc_ms,
            first_event_utc_ms,
            window_start_utc_ms,
            window_end_utc_ms,
            pending_secs,
            segments,
        });
    }

    Ok(result)
}

fn summarize_segment_durations(
    span_secs: i64,
    segments: &[ExplainedSegment],
) -> (i64, i64, i64, i64, i64, i64) {
    let sum_ms = |cat: CoverageCategory| -> i64 {
        segments
            .iter()
            .filter(|s| s.category == cat)
            .map(|s| s.end_utc_ms.saturating_sub(s.start_utc_ms))
            .sum()
    };

    let obs_ms = sum_ms(CoverageCategory::Observed);
    let asl_ms = sum_ms(CoverageCategory::DeviceAsleepOrOff);
    let pau_ms = sum_ms(CoverageCategory::Paused);
    let stp_ms = sum_ms(CoverageCategory::AgentNotRunning);
    let pen_ms = sum_ms(CoverageCategory::Pending);
    let mis_ms = sum_ms(CoverageCategory::Missing);

    let mut observed_secs = (obs_ms / 1000).min(span_secs);
    let mut asleep_secs = (asl_ms / 1000).min(span_secs.saturating_sub(observed_secs));
    let mut paused_secs = (pau_ms / 1000).min(
        span_secs
            .saturating_sub(observed_secs)
            .saturating_sub(asleep_secs),
    );
    let mut agent_stopped_secs = (stp_ms / 1000).min(
        span_secs
            .saturating_sub(observed_secs)
            .saturating_sub(asleep_secs)
            .saturating_sub(paused_secs),
    );

    let remaining = span_secs
        .saturating_sub(observed_secs)
        .saturating_sub(asleep_secs)
        .saturating_sub(paused_secs)
        .saturating_sub(agent_stopped_secs);

    let has_missing_seg = segments
        .iter()
        .any(|s| s.category == CoverageCategory::Missing);
    let mut pending_secs = if pen_ms > 0 {
        if !has_missing_seg {
            remaining
        } else {
            (pen_ms / 1000).min(remaining)
        }
    } else {
        0
    };
    let rem_after_pending = remaining.saturating_sub(pending_secs);
    let missing_secs = if has_missing_seg {
        (mis_ms / 1000).min(rem_after_pending)
    } else {
        0
    };

    // Attribute non-missing sub-second floor truncation drift back to present non-missing categories
    // so `Totals` sum cleanly to `span_secs` instead of inflating `missing_secs`.
    let drift = rem_after_pending.saturating_sub(missing_secs);
    if drift > 0 {
        if obs_ms > 0 {
            observed_secs += drift;
        } else if asl_ms > 0 {
            asleep_secs += drift;
        } else if pau_ms > 0 {
            paused_secs += drift;
        } else if stp_ms > 0 {
            agent_stopped_secs += drift;
        } else if pen_ms > 0 {
            pending_secs += drift;
        }
    }

    (
        observed_secs,
        asleep_secs,
        paused_secs,
        agent_stopped_secs,
        pending_secs,
        missing_secs,
    )
}

/// Phone-specific coverage calculation (`device.kind == "phone"`):
/// - Anchor at the first `usage_checkpoint` (or earliest non-summary event), excluding midnight-stamped day summaries like `steps`, `battery_sample`, `notification_summary`.
/// - `usage_checkpoint` intervals define observed time (screen-on/queried without gaps).
/// - `screen_state` `screen_off` -> `screen_on`/`unlocked` defines standby (`asleep_secs`), overriding checkpoint spans so overnight screen-off shows cleanly as standby rather than missing.
/// - `device_lifecycle` `shutdown` -> `boot` and `boot` without `shutdown` treat restarts as normal standby/off, never crash gaps.
/// - `agent_stop(paused)` -> `agent_start(resumed)` maps to `paused_secs`.
/// - Live trailing gaps `<= 12h` (`PHONE_PENDING_SYNC_THRESHOLD_MS`) stay `pending`; longer uncovered intervals become `missing`.
fn explain_phone_coverage(
    device_id: &str,
    device_name: &str,
    device_kind: &str,
    device_created_at_utc_ms: i64,
    events: &[CoverageEventRow],
    now_utc_ms: i64,
) -> Vec<ExplainedDayCoverage> {
    let Some(first_anchor_ms) = events
        .iter()
        .find(|e| e.kind == "usage_checkpoint")
        .map(|e| e.start_utc_ms)
        .or_else(|| {
            events
                .iter()
                .find(|e| {
                    !matches!(
                        e.kind.as_str(),
                        "steps" | "battery_sample" | "notification_summary"
                    )
                })
                .map(|e| e.start_utc_ms)
        })
    else {
        return Vec::new();
    };
    let first_event_utc_ms = first_anchor_ms;
    let eval_start_base_ms = first_event_utc_ms.max(device_created_at_utc_ms);

    let mut checkpoint_raw: Vec<LabeledInterval> = Vec::new();
    let mut session_raw: Vec<LabeledInterval> = Vec::new();
    let mut asleep_raw: Vec<LabeledInterval> = Vec::new();
    let mut paused_raw: Vec<LabeledInterval> = Vec::new();
    let mut stopped_raw: Vec<LabeledInterval> = Vec::new();
    let mut day_tz: BTreeMap<Date, i32> = BTreeMap::new();
    let mut day_counts: BTreeMap<Date, i64> = BTreeMap::new();

    let mut open_off: Option<OpenOff> = None;
    let mut last_activity_ms: Option<i64> = None;

    for ev in events {
        let offset = UtcOffset::from_whole_seconds(ev.tz_offset_secs).unwrap_or(UtcOffset::UTC);
        if let Some(d_start) = local_date(ev.start_utc_ms, offset) {
            day_tz.entry(d_start).or_insert(ev.tz_offset_secs);
            *day_counts.entry(d_start).or_insert(0) += 1;
        }
        if let Some(d_end) = local_date(ev.end_utc_ms, offset) {
            day_tz.entry(d_end).or_insert(ev.tz_offset_secs);
        }

        let label = format_event_label(ev);

        match ev.kind.as_str() {
            "usage_checkpoint" => {
                if ev.end_utc_ms > ev.start_utc_ms {
                    checkpoint_raw.push(LabeledInterval {
                        start_ms: ev.start_utc_ms,
                        end_ms: ev.end_utc_ms,
                        start_label: label.clone(),
                        end_label: label,
                    });
                    add_spanned_dates(&mut day_tz, ev.start_utc_ms, ev.end_utc_ms, ev.tz_offset_secs);
                }
                last_activity_ms = Some(
                    last_activity_ms.map_or(ev.end_utc_ms, |prev| prev.max(ev.end_utc_ms)),
                );
            }
            "screen_session" => {
                if ev.end_utc_ms > ev.start_utc_ms {
                    session_raw.push(LabeledInterval {
                        start_ms: ev.start_utc_ms,
                        end_ms: ev.end_utc_ms,
                        start_label: label.clone(),
                        end_label: label,
                    });
                }
                last_activity_ms = Some(
                    last_activity_ms.map_or(ev.end_utc_ms, |prev| prev.max(ev.end_utc_ms)),
                );
            }
            "screen_state" => {
                let state = serde_json::from_str::<Value>(&ev.metadata)
                    .ok()
                    .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_owned));
                match state.as_deref() {
                    Some("screen_off") => {
                        if open_off.is_none() {
                            open_off = Some(OpenOff {
                                start_ms: ev.start_utc_ms,
                                kind: OffKind::DeviceOff,
                                start_label: label,
                            });
                        }
                    }
                    Some("screen_on" | "unlocked") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            let target = match off.kind {
                                OffKind::DeviceOff => &mut asleep_raw,
                                OffKind::Paused => &mut paused_raw,
                                OffKind::AgentStopped => &mut stopped_raw,
                            };
                            target.push(LabeledInterval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                                start_label: off.start_label,
                                end_label: label,
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                    }
                    _ => {}
                }
                last_activity_ms = Some(
                    last_activity_ms.map_or(ev.start_utc_ms, |prev| prev.max(ev.start_utc_ms)),
                );
            }
            "device_lifecycle" => {
                let meta = serde_json::from_str::<Value>(&ev.metadata).ok();
                let state = meta
                    .as_ref()
                    .and_then(|v| v.get("state"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let reason = meta
                    .as_ref()
                    .and_then(|v| v.get("reason"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                match state.as_deref() {
                    Some("suspend") | Some("shutdown") => {
                        match open_off {
                            None => {
                                open_off = Some(OpenOff {
                                    start_ms: ev.start_utc_ms,
                                    kind: OffKind::DeviceOff,
                                    start_label: label,
                                });
                            }
                            Some(ref mut off) => off.kind = OffKind::DeviceOff,
                        }
                    }
                    Some("agent_stop") => {
                        if open_off.is_none() {
                            let kind = if reason.as_deref() == Some("paused") {
                                OffKind::Paused
                            } else {
                                OffKind::AgentStopped
                            };
                            open_off = Some(OpenOff {
                                start_ms: ev.start_utc_ms,
                                kind,
                                start_label: label,
                            });
                        }
                    }
                    Some("resume") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            asleep_raw.push(LabeledInterval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                                start_label: off.start_label,
                                end_label: label,
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                    }
                    Some("boot") => {
                        // Treat boot without shutdown as normal reboot/standby rather than a crash.
                        if let Some(off) = open_off.take() {
                            if ev.start_utc_ms > off.start_ms {
                                asleep_raw.push(LabeledInterval {
                                    start_ms: off.start_ms,
                                    end_ms: ev.start_utc_ms,
                                    start_label: off.start_label,
                                    end_label: label,
                                });
                                add_spanned_dates(
                                    &mut day_tz,
                                    off.start_ms,
                                    ev.start_utc_ms,
                                    ev.tz_offset_secs,
                                );
                            }
                        } else if let Some(prev_ms) = last_activity_ms
                            && ev.start_utc_ms > prev_ms
                        {
                            asleep_raw.push(LabeledInterval {
                                start_ms: prev_ms,
                                end_ms: ev.start_utc_ms,
                                start_label: "reboot (no shutdown event)".to_owned(),
                                end_label: label,
                            });
                            add_spanned_dates(&mut day_tz, prev_ms, ev.start_utc_ms, ev.tz_offset_secs);
                        }
                    }
                    Some("agent_start") => {
                        if let Some(off) = open_off.take()
                            && ev.start_utc_ms > off.start_ms
                        {
                            let target = match off.kind {
                                OffKind::DeviceOff => &mut asleep_raw,
                                OffKind::Paused => &mut paused_raw,
                                OffKind::AgentStopped => &mut stopped_raw,
                            };
                            target.push(LabeledInterval {
                                start_ms: off.start_ms,
                                end_ms: ev.start_utc_ms,
                                start_label: off.start_label,
                                end_label: label,
                            });
                            add_spanned_dates(
                                &mut day_tz,
                                off.start_ms,
                                ev.start_utc_ms,
                                ev.tz_offset_secs,
                            );
                        }
                    }
                    _ => {}
                }
                last_activity_ms = Some(
                    last_activity_ms.map_or(ev.start_utc_ms, |prev| prev.max(ev.start_utc_ms)),
                );
            }
            _ => {}
        }
    }

    if let Some(off) = open_off
        && now_utc_ms > off.start_ms
    {
        let fallback_tz = *day_tz.values().next_back().unwrap_or(&0);
        let (target, end_label) = match off.kind {
            OffKind::DeviceOff => (&mut asleep_raw, "now (standby/off)".to_owned()),
            OffKind::Paused => (&mut paused_raw, "now (paused)".to_owned()),
            OffKind::AgentStopped => (&mut stopped_raw, "now (agent not running)".to_owned()),
        };
        target.push(LabeledInterval {
            start_ms: off.start_ms,
            end_ms: now_utc_ms,
            start_label: off.start_label,
            end_label,
        });
        add_spanned_dates(&mut day_tz, off.start_ms, now_utc_ms, fallback_tz);
    }

    let anchor_tz = *day_tz.values().next().unwrap_or(&0);
    let anchor_offset = UtcOffset::from_whole_seconds(anchor_tz).unwrap_or(UtcOffset::UTC);
    if let Some(anchor_day) = local_date(eval_start_base_ms, anchor_offset) {
        day_tz.entry(anchor_day).or_insert(anchor_tz);
    }

    let checkpoint_merged = merge_labeled_intervals(checkpoint_raw);
    let session_merged = merge_labeled_intervals(session_raw);
    let asleep_merged = merge_labeled_intervals(asleep_raw);
    let paused_merged = merge_labeled_intervals(paused_raw);
    let stopped_merged = merge_labeled_intervals(stopped_raw);

    let all_days: BTreeSet<Date> = day_tz.keys().copied().collect();
    let mut result = Vec::new();

    for day in all_days {
        let tz_secs = day_tz[&day];
        let offset = UtcOffset::from_whole_seconds(tz_secs).unwrap_or(UtcOffset::UTC);
        let Some((day_start_ms, day_end_ms)) = local_day_bounds_utc_ms(day, offset) else {
            continue;
        };

        let window_start_utc_ms = day_start_ms.max(eval_start_base_ms);
        let window_end_utc_ms = day_end_ms.min(now_utc_ms);
        if window_end_utc_ms <= window_start_utc_ms {
            continue;
        }

        let span_secs = (window_end_utc_ms - window_start_utc_ms) / 1000;
        let cp_in_day =
            clip_labeled_intervals(&checkpoint_merged, window_start_utc_ms, window_end_utc_ms);
        let sess_in_day =
            clip_labeled_intervals(&session_merged, window_start_utc_ms, window_end_utc_ms);
        let asleep_in_day =
            clip_labeled_intervals(&asleep_merged, window_start_utc_ms, window_end_utc_ms);
        let paused_in_day =
            clip_labeled_intervals(&paused_merged, window_start_utc_ms, window_end_utc_ms);
        let stopped_in_day =
            clip_labeled_intervals(&stopped_merged, window_start_utc_ms, window_end_utc_ms);

        // Phone priority:
        // 1. Active `screen_session` (foreground app) is always observed (overrides standby).
        // 2. `paused` (`agent_stop:paused -> agent_start:resumed`).
        // 3. `standby/off` (`screen_state:screen_off`, `shutdown->boot`, normal `boot`) beats `usage_checkpoint` so overnight screen-off counts as standby.
        // 4. Remaining `usage_checkpoint` time (screen-on/idle successfully queried) is observed.
        // 5. Remaining `agent_stopped`.
        let sess_spans = to_intervals(&sess_in_day);
        let paused_net = subtract_labeled_intervals(&paused_in_day, &sess_spans);
        let paused_spans = to_intervals(&paused_net);

        let asleep_net = subtract_labeled_intervals(
            &subtract_labeled_intervals(&asleep_in_day, &sess_spans),
            &paused_spans,
        );
        let asleep_spans = to_intervals(&asleep_net);

        let cp_net = subtract_labeled_intervals(
            &subtract_labeled_intervals(&cp_in_day, &paused_spans),
            &asleep_spans,
        );

        let mut combined_obs = sess_in_day;
        combined_obs.extend(cp_net);
        let obs_in_day = merge_labeled_intervals(combined_obs);
        let obs_spans = to_intervals(&obs_in_day);

        let stopped_net = subtract_labeled_intervals(
            &subtract_labeled_intervals(
                &subtract_labeled_intervals(&stopped_in_day, &obs_spans),
                &paused_spans,
            ),
            &asleep_spans,
        );

        let is_live_tail = window_end_utc_ms == now_utc_ms && window_end_utc_ms < day_end_ms;
        let segments = build_explained_segments(
            &obs_in_day,
            &asleep_net,
            &paused_net,
            &stopped_net,
            window_start_utc_ms,
            window_end_utc_ms,
            is_live_tail,
            PHONE_PENDING_SYNC_THRESHOLD_MS,
        );

        let (
            observed_secs,
            asleep_secs,
            paused_secs,
            agent_stopped_secs,
            pending_secs,
            missing_secs,
        ) = summarize_segment_durations(span_secs, &segments);

        result.push(ExplainedDayCoverage {
            summary: ComputedDayCoverage {
                device_id: device_id.to_owned(),
                day: day.to_string(),
                tz_offset_secs: tz_secs,
                observed_secs,
                asleep_secs,
                paused_secs,
                agent_stopped_secs,
                missing_secs,
                event_count: *day_counts.get(&day).unwrap_or(&0),
            },
            device_name: device_name.to_owned(),
            device_kind: device_kind.to_owned(),
            device_created_at_utc_ms,
            first_event_utc_ms,
            window_start_utc_ms,
            window_end_utc_ms,
            pending_secs,
            segments,
        });
    }

    result
}

fn to_intervals(items: &[LabeledInterval]) -> Vec<Interval> {
    items
        .iter()
        .map(|iv| Interval {
            start_ms: iv.start_ms,
            end_ms: iv.end_ms,
        })
        .collect()
}

fn merge_labeled_intervals(mut items: Vec<LabeledInterval>) -> Vec<LabeledInterval> {
    items.retain(|iv| iv.end_ms > iv.start_ms);
    if items.is_empty() {
        return items;
    }
    items.sort_by_key(|iv| (iv.start_ms, iv.end_ms));
    let mut merged = vec![items[0].clone()];
    for iv in items.into_iter().skip(1) {
        let last = merged.last_mut().unwrap();
        if iv.start_ms <= last.end_ms {
            if iv.end_ms >= last.end_ms {
                last.end_ms = iv.end_ms;
                last.end_label = iv.end_label;
            }
        } else {
            merged.push(iv);
        }
    }
    merged
}

fn clip_labeled_intervals(
    items: &[LabeledInterval],
    start_ms: i64,
    end_ms: i64,
) -> Vec<LabeledInterval> {
    let mut out = Vec::new();
    for iv in items {
        let s = iv.start_ms.max(start_ms);
        let e = iv.end_ms.min(end_ms);
        if e > s {
            out.push(LabeledInterval {
                start_ms: s,
                end_ms: e,
                start_label: iv.start_label.clone(),
                end_label: iv.end_label.clone(),
            });
        }
    }
    merge_labeled_intervals(out)
}

fn subtract_labeled_intervals(
    base: &[LabeledInterval],
    subtract: &[Interval],
) -> Vec<LabeledInterval> {
    let mut result = base.to_vec();
    for sub in subtract {
        let mut next = Vec::with_capacity(result.len());
        for iv in result {
            if sub.end_ms <= iv.start_ms || sub.start_ms >= iv.end_ms {
                next.push(iv);
            } else {
                if sub.start_ms > iv.start_ms {
                    next.push(LabeledInterval {
                        start_ms: iv.start_ms,
                        end_ms: sub.start_ms,
                        start_label: iv.start_label.clone(),
                        end_label: iv.end_label.clone(),
                    });
                }
                if sub.end_ms < iv.end_ms {
                    next.push(LabeledInterval {
                        start_ms: sub.end_ms,
                        end_ms: iv.end_ms,
                        start_label: iv.start_label.clone(),
                        end_label: iv.end_label.clone(),
                    });
                }
            }
        }
        result = next;
    }
    result
}

fn build_explained_segments(
    observed: &[LabeledInterval],
    asleep: &[LabeledInterval],
    paused: &[LabeledInterval],
    stopped: &[LabeledInterval],
    window_start_ms: i64,
    window_end_ms: i64,
    is_live_tail: bool,
    pending_threshold_ms: i64,
) -> Vec<ExplainedSegment> {
    let mut all: Vec<ExplainedSegment> = Vec::new();
    for iv in observed {
        all.push(ExplainedSegment {
            start_utc_ms: iv.start_ms,
            end_utc_ms: iv.end_ms,
            category: CoverageCategory::Observed,
            start_event: iv.start_label.clone(),
            end_event: iv.end_label.clone(),
        });
    }
    for iv in asleep {
        all.push(ExplainedSegment {
            start_utc_ms: iv.start_ms,
            end_utc_ms: iv.end_ms,
            category: CoverageCategory::DeviceAsleepOrOff,
            start_event: iv.start_label.clone(),
            end_event: iv.end_label.clone(),
        });
    }
    for iv in paused {
        all.push(ExplainedSegment {
            start_utc_ms: iv.start_ms,
            end_utc_ms: iv.end_ms,
            category: CoverageCategory::Paused,
            start_event: iv.start_label.clone(),
            end_event: iv.end_label.clone(),
        });
    }
    for iv in stopped {
        all.push(ExplainedSegment {
            start_utc_ms: iv.start_ms,
            end_utc_ms: iv.end_ms,
            category: CoverageCategory::AgentNotRunning,
            start_event: iv.start_label.clone(),
            end_event: iv.end_label.clone(),
        });
    }
    all.sort_by_key(|s| (s.start_utc_ms, s.end_utc_ms));

    let mut partitioned = Vec::with_capacity(all.len() + 2);
    let mut cursor = window_start_ms;
    let mut prev_label = "window_start".to_owned();

    for mut seg in all {
        if seg.start_utc_ms > cursor {
            let gap_ms = seg.start_utc_ms - cursor;
            if gap_ms >= MIN_MISSING_GAP_MS {
                partitioned.push(ExplainedSegment {
                    start_utc_ms: cursor,
                    end_utc_ms: seg.start_utc_ms,
                    category: CoverageCategory::Missing,
                    start_event: prev_label.clone(),
                    end_event: seg.start_event.clone(),
                });
            } else if let Some(prev) = partitioned.last_mut() {
                // Absorb sub-2s interior noise gaps (e.g. 474ms sample->suspend) into previous segment.
                prev.end_utc_ms = seg.start_utc_ms;
            } else {
                seg.start_utc_ms = cursor;
            }
        }
        prev_label = seg.end_event.clone();
        cursor = seg.end_utc_ms.max(cursor);
        partitioned.push(seg);
    }

    if window_end_ms > cursor {
        let trailing_ms = window_end_ms - cursor;
        if is_live_tail && trailing_ms <= pending_threshold_ms {
            partitioned.push(ExplainedSegment {
                start_utc_ms: cursor,
                end_utc_ms: window_end_ms,
                category: CoverageCategory::Pending,
                start_event: prev_label,
                end_event: "now (pending)".to_owned(),
            });
        } else if trailing_ms >= MIN_MISSING_GAP_MS {
            partitioned.push(ExplainedSegment {
                start_utc_ms: cursor,
                end_utc_ms: window_end_ms,
                category: CoverageCategory::Missing,
                start_event: prev_label,
                end_event: "window_end".to_owned(),
            });
        } else if let Some(prev) = partitioned.last_mut() {
            prev.end_utc_ms = window_end_ms;
        }
    }

    partitioned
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

        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(d1_start)
            .bind(&dev.id)
            .execute(&pool)
            .await
            .unwrap();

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
        // Day 1 starts at 22:00 (first event): 3600s observed (22:00..23:00) + 3600s asleep (23:00..24:00) = 7200s total, 0s missing
        assert_eq!(rows[0].0, "2026-12-01");
        assert_eq!(rows[0].1, 3600);
        assert_eq!(rows[0].2, 3600);
        assert_eq!(rows[0].3, 0);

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

        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(d_start)
            .bind(&dev.id)
            .execute(&pool)
            .await
            .unwrap();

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
        // Day coverage starts at first event (01:00), so day span is 23h (82800s), not 24h.
        assert_eq!(observed + asleep + agent_stopped + missing, 23 * 3600);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn coverage_starts_at_device_first_event_or_created_at_and_explains_intervals() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_coverage_1540_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let dev = devices::create_device(&pool, "g15-windows", DeviceKind::Laptop)
            .await
            .unwrap();

        // Device registered at 15:40 UTC on 2026-12-06; first event occurs after, while a pre-registration
        // OS boot event at 09:00 must NOT inflate day span or missing/agent_stopped before 15:40.
        let d = Date::from_calendar_date(2026, time::Month::December, 6).unwrap();
        let (d_start, _) = local_day_bounds_utc_ms(d, UtcOffset::UTC).unwrap();
        let reg_1540 = d_start + (15 * 3600 + 40 * 60) * 1000;
        let boot_0900 = d_start + 9 * 3600 * 1000;
        let focus_1600 = d_start + 16 * 3600 * 1000;
        let suspend_1600 = focus_1600;
        let resume_1617_46 = suspend_1600 + 1066 * 1000;
        let eval_1640 = reg_1540 + 3600 * 1000;

        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(reg_1540)
            .bind(&dev.id)
            .execute(&pool)
            .await
            .unwrap();

        insert_event(
            &pool,
            "r0",
            "e0",
            &dev.id,
            1,
            "device_lifecycle",
            boot_0900,
            boot_0900,
            0,
            "{\"state\":\"boot\",\"reason\":\"os_uptime\"}",
        )
        .await;
        insert_event(
            &pool,
            "r1",
            "e1",
            &dev.id,
            2,
            "device_lifecycle",
            reg_1540,
            reg_1540,
            0,
            "{\"state\":\"agent_start\"}",
        )
        .await;
        // 15:40..16:00 observed (1200s)
        insert_event(
            &pool,
            "r2",
            "e2",
            &dev.id,
            3,
            "app_focus",
            reg_1540,
            focus_1600,
            0,
            "{\"app\":\"Code.exe\",\"closed_reason\":\"suspend\"}",
        )
        .await;
        // 16:00:00..16:17:46 device asleep/off (1066s)
        insert_event(
            &pool,
            "r3",
            "e3",
            &dev.id,
            4,
            "device_lifecycle",
            suspend_1600,
            suspend_1600,
            0,
            "{\"state\":\"suspend\",\"reason\":\"power_notify\"}",
        )
        .await;
        insert_event(
            &pool,
            "r4",
            "e4",
            &dev.id,
            5,
            "device_lifecycle",
            resume_1617_46,
            resume_1617_46,
            0,
            "{\"state\":\"resume\",\"reason\":\"gap_secs:1066\"}",
        )
        .await;

        rebuild_all_at(&pool, eval_1640).await.unwrap();
        let explained = explain_filtered(&pool, Some("g15-windows"), Some("2026-12-06"), eval_1640)
            .await
            .unwrap();
        assert_eq!(explained.len(), 1);
        let day_rep = &explained[0];
        assert_eq!(day_rep.window_start_utc_ms, reg_1540);
        assert_eq!(day_rep.window_end_utc_ms, eval_1640);
        // Day total starts at 15:40 -> evaluated up to 16:40 = 3600s total (never 00:00 or 09:00).
        assert_eq!(
            day_rep.summary.observed_secs
                + day_rep.summary.asleep_secs
                + day_rep.summary.agent_stopped_secs
                + day_rep.summary.missing_secs,
            3600
        );
        assert_eq!(day_rep.summary.observed_secs, 1200);
        assert_eq!(day_rep.summary.asleep_secs, 1066);
        assert_eq!(day_rep.summary.agent_stopped_secs, 0);
        assert_eq!(day_rep.summary.missing_secs, 3600 - 1200 - 1066);

        assert_eq!(day_rep.segments.len(), 3);
        assert_eq!(day_rep.segments[0].category, CoverageCategory::Observed);
        assert_eq!(day_rep.segments[1].category, CoverageCategory::DeviceAsleepOrOff);
        assert!(day_rep.segments[1].start_event.contains("suspend"));
        assert!(day_rep.segments[1].end_event.contains("resume"));
        assert_eq!(day_rep.segments[2].category, CoverageCategory::Missing);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn trailing_gap_under_45s_is_pending_and_pre_resume_sample_does_not_split_suspend() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_coverage_pending_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let dev = devices::create_device(&pool, "g15-windows", DeviceKind::Laptop)
            .await
            .unwrap();

        let d = Date::from_calendar_date(2026, time::Month::December, 6).unwrap();
        let (d_start, _) = local_day_bounds_utc_ms(d, UtcOffset::UTC).unwrap();
        let t_start = d_start + 17 * 3600 * 1000;
        let t_susp = t_start + 300 * 1000; // 17:05:00
        // Simulate stray wake system_sample arriving 2s before PBT_APMRESUMEAUTOMATIC (1081s total sleep)
        let t_stray_wake_sample = t_susp + 1079 * 1000;
        let t_resume = t_susp + 1081 * 1000;
        // Simulate display off while machine keeps running: continuous 15s system_sample ticks remain observed.
        let t_disp_sample_1 = t_resume + 15_000;
        let t_disp_sample_2 = t_resume + 30_000;

        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(t_start)
            .bind(&dev.id)
            .execute(&pool)
            .await
            .unwrap();

        insert_event(
            &pool,
            "r1",
            "e1",
            &dev.id,
            1,
            "app_focus",
            t_start,
            t_susp,
            0,
            "{\"app\":\"Code.exe\",\"closed_reason\":\"suspend\"}",
        )
        .await;
        insert_event(
            &pool,
            "r2",
            "e2",
            &dev.id,
            2,
            "device_lifecycle",
            t_susp,
            t_susp,
            0,
            "{\"state\":\"suspend\",\"reason\":\"power_notify\"}",
        )
        .await;
        insert_event(
            &pool,
            "r3",
            "e3",
            &dev.id,
            3,
            "system_sample",
            t_stray_wake_sample,
            t_stray_wake_sample,
            0,
            "{}",
        )
        .await;
        insert_event(
            &pool,
            "r4",
            "e4",
            &dev.id,
            4,
            "device_lifecycle",
            t_resume,
            t_resume,
            0,
            "{\"state\":\"resume\",\"gap_secs\":1081}",
        )
        .await;
        insert_event(
            &pool,
            "r5",
            "e5",
            &dev.id,
            5,
            "system_sample",
            t_disp_sample_1,
            t_disp_sample_1,
            0,
            "{}",
        )
        .await;
        insert_event(
            &pool,
            "r6",
            "e6",
            &dev.id,
            6,
            "system_sample",
            t_disp_sample_2,
            t_disp_sample_2,
            0,
            "{}",
        )
        .await;

        // 1. At now = t_disp_sample_2 + 10s (under 45s threshold): trailing edge is Pending, NOT missing!
        let eval_pending = t_disp_sample_2 + 10_000;
        let rep_pending = explain_filtered(&pool, Some("g15-windows"), Some("2026-12-06"), eval_pending)
            .await
            .unwrap();
        assert_eq!(rep_pending.len(), 1);
        let p = &rep_pending[0];
        assert_eq!(p.summary.asleep_secs, 1081);
        assert_eq!(p.summary.observed_secs, 300 + 30);
        assert_eq!(p.summary.missing_secs, 0);
        assert_eq!(p.pending_secs, 10);
        // Only ONE uninterrupted device asleep/off segment (no 15s hole in the middle).
        assert_eq!(
            p.segments
                .iter()
                .filter(|s| s.category == CoverageCategory::DeviceAsleepOrOff)
                .count(),
            1
        );
        assert_eq!(
            p.segments.last().unwrap().category,
            CoverageCategory::Pending
        );

        // 2. At now = t_disp_sample_2 + 46s (> 45s threshold): trailing edge flips from Pending to Missing!
        let eval_missing = t_disp_sample_2 + 46_000;
        let rep_missing = explain_filtered(&pool, Some("g15-windows"), Some("2026-12-06"), eval_missing)
            .await
            .unwrap();
        let m = &rep_missing[0];
        assert_eq!(m.pending_secs, 0);
        assert_eq!(m.summary.missing_secs, 46);
        assert_eq!(
            m.segments.last().unwrap().category,
            CoverageCategory::Missing
        );

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn separates_paused_from_agent_not_running_and_device_asleep() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_coverage_paused_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let dev = devices::create_device(&pool, "g15-windows", DeviceKind::Laptop)
            .await
            .unwrap();

        let d = Date::from_calendar_date(2026, time::Month::December, 6).unwrap();
        let (d_start, d_end) = local_day_bounds_utc_ms(d, UtcOffset::UTC).unwrap();
        let t0 = d_start + 10 * 3600 * 1000;
        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(t0)
            .bind(&dev.id)
            .execute(&pool)
            .await
            .unwrap();

        // 10:00..11:00 (3600s) observed app_focus
        let t1 = t0 + 3600 * 1000;
        // 11:00..12:30 (5400s) explicitly paused (`agent_stop:paused` -> `agent_start:resumed`)
        let t2 = t1 + 5400 * 1000;
        // 12:30..13:00 (1800s) clean_exit (`agent_stop:clean_exit` -> `agent_start`) => agent not running
        let t3 = t2 + 1800 * 1000;
        // 13:00..14:00 (3600s) suspend -> resume => device asleep/off
        let t4 = t3 + 3600 * 1000;

        insert_event(
            &pool,
            "r1",
            "e1",
            &dev.id,
            1,
            "app_focus",
            t0,
            t1,
            0,
            "{\"app\":\"Code.exe\",\"closed_reason\":\"pause\"}",
        )
        .await;
        insert_event(
            &pool,
            "r2",
            "e2",
            &dev.id,
            2,
            "device_lifecycle",
            t1,
            t1,
            0,
            "{\"state\":\"agent_stop\",\"reason\":\"paused\"}",
        )
        .await;
        insert_event(
            &pool,
            "r3",
            "e3",
            &dev.id,
            3,
            "device_lifecycle",
            t2,
            t2,
            0,
            "{\"state\":\"agent_start\",\"reason\":\"resumed\"}",
        )
        .await;
        insert_event(
            &pool,
            "r4",
            "e4",
            &dev.id,
            4,
            "device_lifecycle",
            t2,
            t2,
            0,
            "{\"state\":\"agent_stop\",\"reason\":\"clean_exit\"}",
        )
        .await;
        insert_event(
            &pool,
            "r5",
            "e5",
            &dev.id,
            5,
            "device_lifecycle",
            t3,
            t3,
            0,
            "{\"state\":\"agent_start\"}",
        )
        .await;
        insert_event(
            &pool,
            "r6",
            "e6",
            &dev.id,
            6,
            "device_lifecycle",
            t3,
            t3,
            0,
            "{\"state\":\"suspend\"}",
        )
        .await;
        insert_event(
            &pool,
            "r7",
            "e7",
            &dev.id,
            7,
            "device_lifecycle",
            t4,
            t4,
            0,
            "{\"state\":\"resume\"}",
        )
        .await;

        rebuild_all_at(&pool, d_end + 1000).await.unwrap();
        let (observed, asleep, paused, agent_stopped, missing): (i64, i64, i64, i64, i64) =
            sqlx::query_as(
                "SELECT observed_secs, asleep_secs, paused_secs, agent_stopped_secs, missing_secs
                 FROM coverage WHERE day = '2026-12-06';",
            )
            .fetch_one(&pool)
            .await
            .unwrap();

        assert_eq!(observed, 3600);
        assert_eq!(paused, 5400);
        assert_eq!(agent_stopped, 1800);
        assert_eq!(asleep, 3600);
        assert_eq!(observed + asleep + paused + agent_stopped + missing, 14 * 3600);

        let explained = explain_filtered(&pool, Some("g15-windows"), Some("2026-12-06"), d_end + 1000)
            .await
            .unwrap();
        assert_eq!(explained[0].segments[1].category, CoverageCategory::Paused);
        assert_eq!(explained[0].segments[2].category, CoverageCategory::AgentNotRunning);
        assert_eq!(explained[0].segments[3].category, CoverageCategory::DeviceAsleepOrOff);

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn ignores_missing_gaps_under_2s_noise_threshold() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_coverage_noise_gap_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let dev = devices::create_device(&pool, "g15-windows", DeviceKind::Laptop)
            .await
            .unwrap();

        let d = Date::from_calendar_date(2026, time::Month::December, 6).unwrap();
        let (d_start, d_end) = local_day_bounds_utc_ms(d, UtcOffset::UTC).unwrap();
        let t0 = d_start + 17 * 3600 * 1000;
        let t_sample = t0 + 15_000;
        // 474ms after system_sample -> suspend (must be ignored, not shown as missing!)
        let t_suspend = t_sample + 474;
        let t_resume = t_suspend + 60_000;
        // Genuine 2.5s missing gap (>= 2s threshold) before next app_focus session
        let t_focus_start = t_resume + 2_500;
        let t_focus_end = t_focus_start + 15_000;

        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(t0)
            .bind(&dev.id)
            .execute(&pool)
            .await
            .unwrap();

        insert_event(&pool, "r1", "e1", &dev.id, 1, "system_sample", t0, t0, 0, "{}").await;
        insert_event(&pool, "r2", "e2", &dev.id, 2, "system_sample", t_sample, t_sample, 0, "{}").await;
        insert_event(
            &pool,
            "r3",
            "e3",
            &dev.id,
            3,
            "device_lifecycle",
            t_suspend,
            t_suspend,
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
            t_resume,
            t_resume,
            0,
            "{\"state\":\"resume\"}",
        )
        .await;
        insert_event(
            &pool,
            "r5",
            "e5",
            &dev.id,
            5,
            "app_focus",
            t_focus_start,
            t_focus_end,
            0,
            "{\"app\":\"code.exe\"}",
        )
        .await;

        let explained = explain_filtered(&pool, Some("g15-windows"), Some("2026-12-06"), t_focus_end)
            .await
            .unwrap();
        assert_eq!(explained.len(), 1);
        let segs = &explained[0].segments;

        // Only the 2.5s missing gap after resume should exist; the 474ms sample->suspend gap is ignored!
        let missing_segs: Vec<&ExplainedSegment> = segs
            .iter()
            .filter(|s| s.category == CoverageCategory::Missing)
            .collect();
        assert_eq!(missing_segs.len(), 1);
        assert_eq!(missing_segs[0].start_utc_ms, t_resume);
        assert_eq!(missing_segs[0].end_utc_ms, t_resume + 2_500);
        assert_eq!(explained[0].summary.missing_secs, 2);

        // And when there are no gaps >= 2s (evaluate right up to t_resume on completed boundary):
        let clean = explain_filtered(&pool, Some("g15-windows"), Some("2026-12-06"), t_resume)
            .await
            .unwrap();
        assert!(
            !clean[0]
                .segments
                .iter()
                .any(|s| s.category == CoverageCategory::Missing)
        );
        assert_eq!(clean[0].summary.missing_secs, 0);

        let _ = d_end;
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn phone_coverage_uses_checkpoints_standby_and_treats_boot_without_shutdown_as_normal() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_phone_coverage_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let phone = devices::create_device(&pool, "galaxy-a33", DeviceKind::Phone)
            .await
            .unwrap();

        let d = Date::from_calendar_date(2026, time::Month::December, 6).unwrap();
        let (d_start, d_end) = local_day_bounds_utc_ms(d, UtcOffset::UTC).unwrap();
        let t0 = d_start + 8 * 3600 * 1000; // 08:00
        sqlx::query("UPDATE devices SET created_at_utc_ms = ? WHERE id = ?;")
            .bind(t0)
            .bind(&phone.id)
            .execute(&pool)
            .await
            .unwrap();

        // 08:00..10:00 (2h): screen on & queried by usage_checkpoint -> observed
        // 10:00..16:00 (6h): screen_off -> screen_on inside checkpoint -> standby (asleep_secs)
        // 16:00..17:00 (1h): usage_checkpoint -> observed
        // 17:00..18:00 (1h): phone battery died / hard reboot -> `boot` at 18:00 WITHOUT `shutdown` -> standby/off (normal, NOT missing!)
        // 18:00..19:00 (1h): paused (`agent_stop:paused` -> `agent_start:resumed`)
        let t_off = t0 + 2 * 3600 * 1000;
        let t_on = t_off + 6 * 3600 * 1000;
        let t_cp_end = t_on + 3600 * 1000; // 17:00
        let t_boot = t_cp_end + 3600 * 1000; // 18:00
        let t_resumed = t_boot + 3600 * 1000; // 19:00

        let insert_phone = |raw_id: &'static str,
                            ev_id: &'static str,
                            seq: i64,
                            kind: &'static str,
                            s: i64,
                            e: i64,
                            meta: &'static str| {
            let pool = &pool;
            let dev_id = phone.id.clone();
            async move {
                sqlx::query(
                    "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload)
                     VALUES (?, ?, 'ep-a33', ?, 'phone', ?, '{}');",
                )
                .bind(raw_id)
                .bind(&dev_id)
                .bind(seq)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();

                sqlx::query(
                    "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms)
                     VALUES (?, ?, ?, 'ep-a33', ?, 'phone', ?, ?, ?, 0, ?, ?);",
                )
                .bind(ev_id)
                .bind(raw_id)
                .bind(&dev_id)
                .bind(seq)
                .bind(kind)
                .bind(s)
                .bind(e)
                .bind(meta)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();
            }
        };

        insert_phone(
            "pr1",
            "pe1",
            1,
            "screen_state",
            t_off,
            t_off,
            "{\"state\":\"screen_off\",\"reason\":\"usage_events\"}",
        )
        .await;
        insert_phone(
            "pr2",
            "pe2",
            2,
            "screen_state",
            t_on,
            t_on,
            "{\"state\":\"screen_on\",\"reason\":\"usage_events\"}",
        )
        .await;
        insert_phone(
            "pr3",
            "pe3",
            3,
            "usage_checkpoint",
            t0,
            t_cp_end,
            "{\"events_emitted\":24,\"sessions_emitted\":8,\"trigger\":\"periodic_work\"}",
        )
        .await;
        insert_phone(
            "pr4",
            "pe4",
            4,
            "device_lifecycle",
            t_boot,
            t_boot,
            "{\"state\":\"boot\",\"reason\":\"boot_completed\"}",
        )
        .await;
        insert_phone(
            "pr5",
            "pe5",
            5,
            "device_lifecycle",
            t_boot,
            t_boot,
            "{\"state\":\"agent_stop\",\"reason\":\"paused\"}",
        )
        .await;
        insert_phone(
            "pr6",
            "pe6",
            6,
            "device_lifecycle",
            t_resumed,
            t_resumed,
            "{\"state\":\"agent_start\",\"reason\":\"resumed\"}",
        )
        .await;

        // Evaluate 4h after last sync (< 12h pending threshold): trailing 4h must be Pending, missing == 0!
        let eval_within_12h = t_resumed + 4 * 3600 * 1000;
        let rep = explain_filtered(&pool, Some("galaxy-a33"), Some("2026-12-06"), eval_within_12h)
            .await
            .unwrap();
        assert_eq!(rep.len(), 1);
        assert_eq!(rep[0].summary.observed_secs, 3 * 3600); // 08..10 + 16..17
        assert_eq!(rep[0].summary.asleep_secs, 7 * 3600); // 6h screen_off standby + 1h reboot without shutdown
        assert_eq!(rep[0].summary.paused_secs, 3600); // 18..19 paused
        assert_eq!(rep[0].pending_secs, 4 * 3600); // <= 12h trailing edge is pending
        assert_eq!(rep[0].summary.missing_secs, 0);

        // Evaluate 13h after last sync (> 12h threshold) -> trailing flips to missing (or past day end).
        let _ = d_end;
        let eval_over_12h = d_start + 24 * 3600 * 1000 - 1000;
        // t_resumed (19:00) -> 24:00 is 5h (<= 12h), so shift a past-day check at d_end + 1000 -> no longer live tail => 5h missing.
        rebuild_all_at(&pool, d_end + 1000).await.unwrap();
        let (obs, asleep, paused, missing): (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT observed_secs, asleep_secs, paused_secs, missing_secs
             FROM coverage WHERE day = '2026-12-06';",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(obs, 3 * 3600);
        assert_eq!(asleep, 7 * 3600);
        assert_eq!(paused, 3600);
        assert_eq!(missing, 5 * 3600);
        let _ = eval_over_12h;

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn phone_midnight_steps_event_does_not_create_missing_gap_and_uses_standby_label() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_phone_steps_anchor_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();

        let tz = 19800i32;
        let d_start = 1_796_581_800_000i64; // 00:00:00 +05:30
        let cp_start = d_start + 41 * 60 * 1000 + 24_000; // 00:41:24 +05:30
        let cp_end = cp_start + 30 * 60 * 1000; // 01:11:24 +05:30

        sqlx::query(
            "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms)
             VALUES ('p_anchor', 'a33-phone', 'phone', 'hash_pa', 'pth_pa', ?);",
        )
        .bind(d_start - 86_400_000)
        .execute(&pool)
        .await
        .unwrap();

        let insert_ev = |rid: &'static str, eid: &'static str, seq: i64, kind: &'static str, s: i64, e: i64, meta: &'static str| {
            let pool = &pool;
            async move {
                sqlx::query(
                    "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload)
                     VALUES (?, 'p_anchor', 'ep1', ?, 'phone', ?, '{}');",
                )
                .bind(rid)
                .bind(seq)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();

                sqlx::query(
                    "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms)
                     VALUES (?, ?, 'p_anchor', 'ep1', ?, 'phone', ?, ?, ?, ?, ?, ?);",
                )
                .bind(eid)
                .bind(rid)
                .bind(seq)
                .bind(kind)
                .bind(s)
                .bind(e)
                .bind(tz)
                .bind(meta)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();
            }
        };

        // Midnight-stamped daily steps event MUST NOT pull window start back to 00:00:00.
        insert_ev(
            "r1",
            "e1",
            1,
            "steps",
            d_start,
            cp_start,
            "{\"origin_package\":\"com.sec.android.app.shealth\",\"granularity\":\"daily\"}",
        )
        .await;
        insert_ev(
            "r2",
            "e2",
            2,
            "usage_checkpoint",
            cp_start,
            cp_end,
            "{\"events_emitted\":5,\"sessions_emitted\":2,\"trigger\":\"periodic_work\"}",
        )
        .await;

        let rep = explain_filtered(&pool, Some("a33-phone"), None, cp_end)
            .await
            .unwrap();
        assert_eq!(rep.len(), 1);
        assert_eq!(rep[0].first_event_utc_ms, cp_start);
        assert_eq!(rep[0].window_start_utc_ms, cp_start);
        assert_eq!(rep[0].summary.missing_secs, 0);
        assert_eq!(rep[0].summary.observed_secs, 30 * 60);
        assert_eq!(
            CoverageCategory::DeviceAsleepOrOff.label_for_device(&rep[0].device_kind),
            "standby"
        );

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn laptop_short_tail_before_clean_stop_and_subsecond_drift_do_not_inflate_missing() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_laptop_tail_drift_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();

        let tz = 19800i32;
        let t0 = 1_796_581_800_100i64; // deliberately non-integer-second ms
        let t_s1 = t0 + 15_400;
        let t_stop = t_s1 + 4_800; // < 15_000 SAMPLE_INTERVAL_MS before clean agent_stop
        let t_resume = t_stop + 10_300;
        let t_end = t_resume + 250;

        sqlx::query(
            "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms)
             VALUES ('l_tail', 'g15-windows', 'laptop', 'hash_lt', 'pth_lt', ?);",
        )
        .bind(t0)
        .execute(&pool)
        .await
        .unwrap();

        let insert_ev = |rid: &'static str, eid: &'static str, seq: i64, kind: &'static str, s: i64, e: i64, meta: &'static str| {
            let pool = &pool;
            async move {
                sqlx::query(
                    "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload)
                     VALUES (?, 'l_tail', 'ep1', ?, 'laptop', ?, '{}');",
                )
                .bind(rid)
                .bind(seq)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();

                sqlx::query(
                    "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms)
                     VALUES (?, ?, 'l_tail', 'ep1', ?, 'laptop', ?, ?, ?, ?, ?, ?);",
                )
                .bind(eid)
                .bind(rid)
                .bind(seq)
                .bind(kind)
                .bind(s)
                .bind(e)
                .bind(tz)
                .bind(meta)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();
            }
        };

        insert_ev("lr1", "le1", 1, "system_sample", t0, t0, "{}").await;
        insert_ev("lr2", "le2", 2, "system_sample", t_s1, t_s1, "{}").await;
        insert_ev(
            "lr3",
            "le3",
            3,
            "device_lifecycle",
            t_stop,
            t_stop,
            "{\"state\":\"agent_stop\",\"reason\":\"clean_exit\"}",
        )
        .await;
        insert_ev(
            "lr4",
            "le4",
            4,
            "device_lifecycle",
            t_resume,
            t_resume,
            "{\"state\":\"agent_start\",\"reason\":\"clean\"}",
        )
        .await;
        insert_ev("lr5", "le5", 5, "system_sample", t_end, t_end, "{}").await;

        let rep = explain_filtered(&pool, Some("g15-windows"), None, t_end)
            .await
            .unwrap();
        assert_eq!(rep.len(), 1);
        assert_eq!(rep[0].summary.missing_secs, 0);
        assert!(
            !rep[0]
                .segments
                .iter()
                .any(|s| s.category == CoverageCategory::Missing)
        );

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
