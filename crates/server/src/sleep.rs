use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, SqlitePool};
use time::{OffsetDateTime, UtcOffset};

use crate::devices;

const MIN_SLEEP_MS: i64 = 3 * 3_600_000;
const MERGE_OFF_GAP_MS: i64 = 60_000;
const WAKE_BRIDGE_MAX_GAP_MS: i64 = 15 * 60_000;
const BRIDGE_MIN_OFF_MS: i64 = 30 * 60_000;
const IDLE_SUSPECTED_MIN_MS: i64 = 60 * 60_000;
const IDLE_GRACE_MS: i64 = 15 * 60_000;
const CHARGING_START_WINDOW_MS: i64 = 15 * 60_000;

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

#[cfg(test)]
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

#[derive(Debug, Clone)]
struct SleepSegment {
    start: i64,
    end: i64,
    tz: i32,
    is_confirmed_idle: bool,
}

#[derive(Debug, Clone)]
struct BridgedSleepGroup {
    start: i64,
    end: i64,
    tz: i32,
    net_ms: i64,
    has_confirmed_idle: bool,
}

fn build_bridged_sleep_groups(
    segments: Vec<SleepSegment>,
    active_laptop_blocks: &[(i64, i64)],
) -> Vec<BridgedSleepGroup> {
    let mut eligible: Vec<SleepSegment> = segments
        .into_iter()
        .filter(|s| s.is_confirmed_idle || (s.end - s.start) >= BRIDGE_MIN_OFF_MS)
        .collect();
    eligible.sort_by_key(|s| (s.start, s.end));

    let mut groups: Vec<BridgedSleepGroup> = Vec::new();
    for seg in eligible {
        let seg_dur = seg.end - seg.start;
        if seg_dur <= 0 {
            continue;
        }
        let can_bridge = match groups.last() {
            Some(prev) => {
                let gap = seg.start - prev.end;
                gap <= WAKE_BRIDGE_MAX_GAP_MS
                    && !active_laptop_blocks
                        .iter()
                        .any(|&(ls, le)| ls < seg.start && le > prev.end)
            }
            None => false,
        };
        if can_bridge {
            if let Some(prev) = groups.last_mut() {
                if seg.start >= prev.end {
                    prev.net_ms += seg_dur;
                } else if seg.end > prev.end {
                    prev.net_ms += seg.end - prev.end;
                }
                prev.end = prev.end.max(seg.end);
                prev.tz = seg.tz;
                prev.has_confirmed_idle |= seg.is_confirmed_idle;
            }
        } else {
            groups.push(BridgedSleepGroup {
                start: seg.start,
                end: seg.end,
                tz: seg.tz,
                net_ms: seg_dur,
                has_confirmed_idle: seg.is_confirmed_idle,
            });
        }
    }
    groups
}

#[derive(Debug, Clone)]
struct SleepOverrideRow {
    decision: String,
    custom_start_utc_ms: Option<i64>,
    custom_end_utc_ms: Option<i64>,
}

#[derive(Debug, FromRow)]
struct RawSleepOverrideRow {
    block_key: String,
    decision: String,
    custom_start_utc_ms: Option<i64>,
    custom_end_utc_ms: Option<i64>,
}

async fn load_sleep_overrides(pool: &SqlitePool) -> Result<HashMap<String, SleepOverrideRow>, sqlx::Error> {
    let rows = sqlx::query_as::<_, RawSleepOverrideRow>(
        "SELECT block_key, decision, custom_start_utc_ms, custom_end_utc_ms FROM sleep_overrides;",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.block_key,
                SleepOverrideRow {
                    decision: r.decision,
                    custom_start_utc_ms: r.custom_start_utc_ms,
                    custom_end_utc_ms: r.custom_end_utc_ms,
                },
            )
        })
        .collect())
}

fn is_charging_for_idle_block(
    battery_samples: &[(i64, bool, Option<i64>)],
    app_start: i64,
    block_end: i64,
) -> bool {
    let start_deadline = app_start.saturating_add(CHARGING_START_WINDOW_MS);
    let prior_plugged = battery_samples
        .iter()
        .rev()
        .find(|&&(ts, _, _)| ts <= app_start)
        .is_some_and(|&(_, chg, pct)| chg || pct == Some(100));

    let anchor_ts = if prior_plugged {
        Some(app_start)
    } else {
        battery_samples
            .iter()
            .find(|&&(ts, chg, pct)| ts >= app_start && ts <= start_deadline && (chg || pct == Some(100)))
            .map(|&(ts, _, _)| ts)
    };

    let Some(anchor) = anchor_ts else {
        return false;
    };

    !battery_samples
        .iter()
        .any(|&(ts, chg, pct)| ts > anchor && ts <= block_end && !chg && pct != Some(100))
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
    let mut active_laptop_blocks: Vec<(i64, i64)> = Vec::new();
    let mut charging_points: Vec<i64> = Vec::new();
    let mut battery_samples: Vec<(i64, bool, Option<i64>)> = Vec::new();
    let mut phone_chunks: Vec<RawPhoneSessionChunk> = Vec::new();
    let mut unlock_points: Vec<i64> = Vec::new();

    for row in rows {
        let meta = serde_json::from_str::<Value>(&row.metadata).ok();
        match row.kind.as_str() {
            "screen_state" => {
                let state = meta
                    .as_ref()
                    .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_owned));
                phone_chunks.push(RawPhoneSessionChunk {
                    kind: "screen_state".to_owned(),
                    start_utc_ms: row.start_utc_ms,
                    end_utc_ms: row.end_utc_ms,
                    tz_offset_secs: row.tz_offset_secs,
                    session_id: None,
                    app: None,
                    closed_reason: state.clone(),
                });
                match state.as_deref() {
                    Some("screen_off" | "locked") => {
                        if open_off.is_none() {
                            open_off = Some((row.start_utc_ms, row.tz_offset_secs));
                        }
                    }
                    Some("screen_on" | "unlocked") => {
                        if state.as_deref() == Some("unlocked") {
                            unlock_points.push(row.start_utc_ms);
                        }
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
                phone_chunks.push(RawPhoneSessionChunk {
                    kind: "screen_session".to_owned(),
                    start_utc_ms: row.start_utc_ms,
                    end_utc_ms: row.end_utc_ms,
                    tz_offset_secs: row.tz_offset_secs,
                    session_id: meta
                        .as_ref()
                        .and_then(|v| v.get("session_id").and_then(Value::as_str).map(str::to_owned)),
                    app: meta
                        .as_ref()
                        .and_then(|v| v.get("app").and_then(Value::as_str).map(str::to_owned)),
                    closed_reason: meta
                        .as_ref()
                        .and_then(|v| v.get("closed_reason").and_then(Value::as_str).map(str::to_owned)),
                });
                if row.end_utc_ms - row.start_utc_ms > 60_000 {
                    active_blocks.push((row.start_utc_ms, row.end_utc_ms));
                }
            }
            "app_focus" => {
                let is_idle = meta
                    .as_ref()
                    .and_then(|v| v.get("idle").and_then(Value::as_bool))
                    .unwrap_or(false);
                if !is_idle && row.end_utc_ms - row.start_utc_ms > 60_000 {
                    active_blocks.push((row.start_utc_ms, row.end_utc_ms));
                    active_laptop_blocks.push((row.start_utc_ms, row.end_utc_ms));
                }
            }
            "battery_sample" => {
                let is_chg = meta
                    .as_ref()
                    .and_then(|v| v.get("is_charging").and_then(Value::as_bool))
                    .unwrap_or(false);
                let pct = meta
                    .as_ref()
                    .and_then(|v| v.get("battery_pct").and_then(Value::as_i64));
                battery_samples.push((row.start_utc_ms, is_chg, pct));
                if is_chg {
                    charging_points.push(row.start_utc_ms);
                }
            }
            _ => {}
        }
    }

    let overrides = load_sleep_overrides(pool).await?;

    // Merge contiguous off/lock spans with tiny <= 60s boundary noise,
    // except across explicit user unlocks (which count as real wake interruptions).
    let mut merged_off: Vec<Span> = Vec::new();
    for sp in off_spans {
        if let Some(last) = merged_off.last_mut()
            && sp.start <= last.end + MERGE_OFF_GAP_MS
            && !unlock_points
                .iter()
                .any(|&u| u >= last.end && u <= sp.start)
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

    // Detect unlocked night sessions (>= 60m, started 22:00..06:00 local time, charging, no unlocks/laptop use)
    // as prompt-only `idle_suspected` candidates. Only user-confirmed ("confirmed") blocks count as sleep.
    let mut idle_suspected: Vec<IdleSuspectedBlock> = Vec::new();
    let mut confirmed_idle_spans: Vec<Span> = Vec::new();
    for sess in coalesce_phone_sessions(&phone_chunks) {
        if sess.end_utc_ms - sess.start_utc_ms < IDLE_SUSPECTED_MIN_MS {
            continue;
        }
        let offset = UtcOffset::from_whole_seconds(sess.tz_offset_secs).unwrap_or(UtcOffset::UTC);
        let Some(start_local) = local_dt(sess.start_utc_ms, offset) else {
            continue;
        };
        let start_hr = start_local.hour();
        if !(start_hr >= 22 || start_hr < 6) {
            continue;
        }
        if unlock_points
            .iter()
            .any(|&ts| ts > sess.start_utc_ms && ts < sess.end_utc_ms)
        {
            continue;
        }
        if active_laptop_blocks
            .iter()
            .any(|&(ls, le)| ls < sess.end_utc_ms && le > sess.start_utc_ms)
        {
            continue;
        }
        if !is_charging_for_idle_block(&battery_samples, sess.start_utc_ms, sess.end_utc_ms) {
            continue;
        }

        let block_key = format!("idle:{}:{}", sess.start_utc_ms, sess.end_utc_ms);
        let default_start = (sess.start_utc_ms + IDLE_GRACE_MS).min(sess.end_utc_ms);
        let ov = overrides.get(&block_key);
        let status = ov
            .map(|o| o.decision.clone())
            .unwrap_or_else(|| "pending".to_owned());
        let est_start = ov
            .and_then(|o| o.custom_start_utc_ms)
            .unwrap_or(default_start)
            .clamp(sess.start_utc_ms, sess.end_utc_ms);
        let est_end = ov
            .and_then(|o| o.custom_end_utc_ms)
            .unwrap_or(sess.end_utc_ms)
            .max(est_start);

        if status == "confirmed" && est_end > est_start {
            confirmed_idle_spans.push(Span {
                start: est_start,
                end: est_end,
                tz: sess.tz_offset_secs,
            });
        }

        idle_suspected.push(IdleSuspectedBlock {
            block_key,
            app: sess.app,
            app_start_utc_ms: sess.start_utc_ms,
            start_utc_ms: est_start,
            end_utc_ms: est_end,
            tz_offset_secs: sess.tz_offset_secs,
            charging: true,
            status,
        });
    }

    // Combine eligible screen-off spans (>= 30m) and user-confirmed idle spans,
    // bridging <= 15m wake gaps with no active laptop input and keeping net sleep exact.
    let all_segments: Vec<SleepSegment> = quiet_spans
        .into_iter()
        .map(|s| SleepSegment {
            start: s.start,
            end: s.end,
            tz: s.tz,
            is_confirmed_idle: false,
        })
        .chain(confirmed_idle_spans.into_iter().map(|s| SleepSegment {
            start: s.start,
            end: s.end,
            tz: s.tz,
            is_confirmed_idle: true,
        }))
        .collect();

    let bridged_groups = build_bridged_sleep_groups(all_segments, &active_laptop_blocks);

    // Keep stretches >= 3h ending in overnight/morning hours (local hour < 14 or started >= 19).
    let mut best_by_wake_day: BTreeMap<String, InferredSleepNight> = BTreeMap::new();
    let mut seen_days: HashMap<String, i64> = HashMap::new();

    for grp in bridged_groups {
        if grp.net_ms < MIN_SLEEP_MS {
            continue;
        }
        let off_key = format!("off:{}:{}", grp.start, grp.end);
        if overrides.get(&off_key).is_some_and(|o| o.decision == "rejected") {
            continue;
        }
        let offset = UtcOffset::from_whole_seconds(grp.tz).unwrap_or(UtcOffset::UTC);
        let Some(start_local) = local_dt(grp.start, offset) else {
            continue;
        };
        let Some(wake_local) = local_dt(grp.end, offset) else {
            continue;
        };

        let start_hr = start_local.hour();
        let wake_hr = wake_local.hour();
        let overnight_like = start_hr >= 19 || start_hr < 7 || wake_hr < 14;
        if !overnight_like {
            continue;
        }

        let wake_day = wake_local.date().to_string();
        let charging_during = grp.has_confirmed_idle
            || charging_points
                .iter()
                .any(|&ts| ts >= grp.start && ts <= grp.end);
        let confidence = if grp.has_confirmed_idle {
            "confirmed (idle-screen + charging)".to_owned()
        } else if charging_during && grp.net_ms >= 5 * 3_600_000 {
            "medium (screen-off + charging)".to_owned()
        } else {
            "estimate (screen-off only)".to_owned()
        };

        let replace = seen_days
            .get(&wake_day)
            .is_none_or(|&prev| grp.net_ms > prev);
        if replace {
            seen_days.insert(wake_day.clone(), grp.net_ms);
            best_by_wake_day.insert(
                wake_day.clone(),
                InferredSleepNight {
                    wake_day,
                    sleep_start_utc_ms: grp.start,
                    wake_utc_ms: grp.end,
                    tz_offset_secs: grp.tz,
                    duration_secs: grp.net_ms / 1000,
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
        idle_suspected,
    })
}

/// Coalesces contiguous `screen_session` chunks sharing the same `session_id` and `app`
/// across `"flush"` boundaries, breaking whenever `screen_off`, `locked`, `app_switch`,
/// or a different `session_id` / `app` intervenes.
pub fn coalesce_phone_sessions(events: &[RawPhoneSessionChunk]) -> Vec<CoalescedPhoneSession> {
    let mut ordered: Vec<&RawPhoneSessionChunk> = events.iter().collect();
    ordered.sort_by_key(|e| (e.start_utc_ms, e.kind.as_str() != "screen_state"));

    let mut out: Vec<CoalescedPhoneSession> = Vec::new();
    let mut cur: Option<CoalescedPhoneSession> = None;

    for ev in ordered {
        match ev.kind.as_str() {
            "screen_state" => {
                if matches!(ev.closed_reason.as_deref(), Some("screen_off" | "locked"))
                    && let Some(finished) = cur.take()
                {
                    out.push(finished);
                }
            }
            "screen_session" => {
                let sid = ev.session_id.as_deref().unwrap_or("").to_owned();
                let app = ev.app.as_deref().unwrap_or("app").to_owned();
                let can_merge = match cur.as_ref() {
                    Some(prev) => {
                        !sid.is_empty()
                            && prev.session_id == sid
                            && prev.app == app
                            && prev.closed_reason.as_deref() == Some("flush")
                            && ev.start_utc_ms <= prev.end_utc_ms + 2_000
                    }
                    None => false,
                };
                if can_merge {
                    if let Some(prev) = cur.as_mut() {
                        prev.end_utc_ms = prev.end_utc_ms.max(ev.end_utc_ms);
                        prev.closed_reason = ev.closed_reason.clone();
                        prev.chunk_count += 1;
                    }
                } else {
                    if let Some(finished) = cur.take() {
                        out.push(finished);
                    }
                    cur = Some(CoalescedPhoneSession {
                        session_id: sid,
                        app,
                        start_utc_ms: ev.start_utc_ms,
                        end_utc_ms: ev.end_utc_ms,
                        tz_offset_secs: ev.tz_offset_secs,
                        closed_reason: ev.closed_reason.clone(),
                        chunk_count: 1,
                    });
                }
            }
            _ => {}
        }
    }

    if let Some(finished) = cur {
        out.push(finished);
    }
    out
}

/// Records user ground truth (`confirmed` / `rejected`) for a sleep or idle-suspected block.
pub async fn set_sleep_override(
    pool: &SqlitePool,
    block_key: &str,
    decision: SleepOverrideDecision,
    custom_start_utc_ms: Option<i64>,
    custom_end_utc_ms: Option<i64>,
) -> Result<(), sqlx::Error> {
    let decision_str = match decision {
        SleepOverrideDecision::Confirmed => "confirmed",
        SleepOverrideDecision::Rejected => "rejected",
    };
    let now = devices::now_utc_ms();
    sqlx::query(
        "INSERT INTO sleep_overrides (block_key, decision, custom_start_utc_ms, custom_end_utc_ms, updated_at_utc_ms)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(block_key) DO UPDATE SET
            decision = excluded.decision,
            custom_start_utc_ms = COALESCE(excluded.custom_start_utc_ms, sleep_overrides.custom_start_utc_ms),
            custom_end_utc_ms = COALESCE(excluded.custom_end_utc_ms, sleep_overrides.custom_end_utc_ms),
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(block_key)
    .bind(decision_str)
    .bind(custom_start_utc_ms)
    .bind(custom_end_utc_ms)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns `true` when `ts_utc_ms` falls within any confirmed or screen-off inferred sleep window.
pub fn is_likely_asleep_timestamp(ts_utc_ms: i64, nights: &[InferredSleepNight]) -> bool {
    nights
        .iter()
        .any(|n| ts_utc_ms >= n.sleep_start_utc_ms && ts_utc_ms <= n.wake_utc_ms)
}

#[cfg(test)]
/// Classifies `listen` events in `[since_ms, until_ms]` as `likely_asleep` against
/// derived sleep intervals (`sleep.nights`), excluding `likely_asleep` tracks when
/// `include_sleep_listens == false`.
pub async fn classify_listens_for_sleep(
    pool: &SqlitePool,
    since_ms: i64,
    until_ms: i64,
    sleep: &SleepSummaryResponse,
    include_sleep_listens: bool,
) -> Result<Vec<TaggedListen>, sqlx::Error> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT start_utc_ms FROM events
         WHERE kind = 'listen'
           AND start_utc_ms >= ? AND start_utc_ms <= ?
         ORDER BY start_utc_ms ASC, id ASC;",
    )
    .bind(since_ms)
    .bind(until_ms)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(ts,)| {
            let likely_asleep = is_likely_asleep_timestamp(ts, &sleep.nights);
            if !include_sleep_listens && likely_asleep {
                None
            } else {
                Some(TaggedListen {
                    start_utc_ms: ts,
                    likely_asleep,
                })
            }
        })
        .collect())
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
