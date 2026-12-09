use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, SqlitePool};
use time::{Date, Duration, OffsetDateTime, UtcOffset, format_description};

use crate::{
    dashboard::format_duration,
    devices,
    queries::classify_laptop_app,
    sleep::{self, SleepSummaryResponse},
};

const DEEP_FOCUS_MIN_MS: i64 = 25 * 60_000;
const FOCUS_BRIDGE_GAP_MS: i64 = 60_000;
const HIGH_LATE_SCREEN_SECS: i64 = 45 * 60;

#[derive(Debug, Default, Deserialize)]
pub struct AnalyticsQuery {
    #[serde(default)]
    pub day: Option<String>,
    #[serde(default)]
    pub days: Option<i64>,
    #[serde(default)]
    pub include_sleep_listens: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaselineMetric {
    pub label: String,
    pub today_value: i64,
    pub baseline_avg: i64,
    pub sample_days: usize,
    pub delta_pct: Option<i64>,
    pub unit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsInsight {
    pub id: String,
    pub headline: String,
    pub detail: String,
    /// `"positive"`, `"neutral"`, or `"warn"`.
    pub tone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsSummaryResponse {
    pub day: String,
    pub window_days: i64,
    pub tz_offset_secs: i32,
    pub deep_focus_blocks: usize,
    pub deep_focus_secs: i64,
    pub longest_focus_streak_secs: i64,
    pub longest_focus_app: Option<String>,
    pub focus_input_ratio_pct: Option<i64>,
    pub phone_unlocks_day: i64,
    pub notifications_per_active_hour: Option<f64>,
    pub music_dev_listens_day: i64,
    #[serde(default)]
    pub music_total_listens_day: i64,
    #[serde(default)]
    pub music_likely_asleep_listens_day: i64,
    #[serde(default)]
    pub include_sleep_listens: bool,
    pub last_night_late_screen_secs: i64,
    pub tonight_late_screen_secs: i64,
    pub baselines: Vec<BaselineMetric>,
    pub insights: Vec<AnalyticsInsight>,
}

#[derive(Debug, FromRow)]
struct AnalyticsRow {
    kind: String,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
    value: Option<f64>,
    metadata: String,
}

fn to_local_date(utc_ms: i64, offset: UtcOffset) -> Option<Date> {
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(utc_ms) * 1_000_000).ok()?;
    Some(dt.to_offset(offset).date())
}

fn day_bounds_ms(date: Date, offset: UtcOffset) -> (i64, i64) {
    let s = (date.midnight().assume_offset(offset).unix_timestamp_nanos() / 1_000_000) as i64;
    (s, s + 86_400_000)
}

fn overlap_ms(a_start: i64, a_end: i64, b_start: i64, b_end: i64) -> i64 {
    let s = a_start.max(b_start);
    let e = a_end.min(b_end);
    (e - s).max(0)
}

fn compute_baseline(
    label: &str,
    unit: &str,
    today_val: i64,
    prior_vals: impl Iterator<Item = i64>,
) -> BaselineMetric {
    let valid: Vec<i64> = prior_vals.filter(|v| *v > 0).collect();
    let sample_days = valid.len();
    let baseline_avg = if sample_days > 0 {
        valid.iter().sum::<i64>() / sample_days as i64
    } else {
        0
    };
    let delta_pct = if sample_days >= 1 && baseline_avg > 0 && today_val > 0 {
        Some((((today_val - baseline_avg) as f64 / baseline_avg as f64) * 100.0).round() as i64)
    } else {
        None
    };

    BaselineMetric {
        label: label.to_owned(),
        today_value: today_val,
        baseline_avg,
        sample_days,
        delta_pct,
        unit: unit.to_owned(),
    }
}

/// Computes deterministic cross-signal focus, pickup, music-overlap, late-screen, and rolling baseline analytics,
/// filtering `likely_asleep` listens unless `include_sleep_listens` is true.
pub async fn compute_cross_signal_analytics_opts(
    pool: &SqlitePool,
    target_day: Option<&str>,
    days: i64,
    include_sleep_listens: bool,
) -> Result<AnalyticsSummaryResponse, sqlx::Error> {
    let clamped_days = days.clamp(3, 30);
    let sleep_summary = sleep::compute_inferred_sleep(pool, clamped_days + 2).await?;
    compute_cross_signal_analytics_with_sleep_opts(
        pool,
        target_day,
        clamped_days,
        &sleep_summary,
        include_sleep_listens,
    )
    .await
}

/// Option-aware shared version reusing an already-computed [`SleepSummaryResponse`] and filtering
/// `likely_asleep` tracks unless `include_sleep_listens` is true.
pub async fn compute_cross_signal_analytics_with_sleep_opts(
    pool: &SqlitePool,
    target_day: Option<&str>,
    days: i64,
    sleep_summary: &SleepSummaryResponse,
    include_sleep_listens: bool,
) -> Result<AnalyticsSummaryResponse, sqlx::Error> {
    let window_days = days.clamp(3, 30);
    let now_ms = devices::now_utc_ms();

    let tz_row: Option<(i32,)> =
        sqlx::query_as("SELECT tz_offset_secs FROM events ORDER BY start_utc_ms DESC LIMIT 1;")
            .fetch_optional(pool)
            .await?;
    let tz_offset_secs = tz_row.map(|(t,)| t).unwrap_or(19_800);
    let offset = UtcOffset::from_whole_seconds(tz_offset_secs).unwrap_or(UtcOffset::UTC);
    let today_date = to_local_date(now_ms, offset).unwrap_or(Date::MIN);

    let day_fmt = format_description::parse_borrowed::<2>("[year]-[month]-[day]")
        .expect("static date format");
    let target_date = target_day
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| Date::parse(s, &day_fmt).ok())
        .unwrap_or(today_date);
    let target_day_str = target_date.format(&day_fmt).unwrap_or_default();

    let (target_start_ms, target_end_ms) = day_bounds_ms(target_date, offset);
    let window_start_date = target_date - Duration::days(window_days - 1);
    let (window_start_ms, _) = day_bounds_ms(window_start_date, offset);
    // Include prior evening starting 22:00 before window_start_date for late-night screen windows.
    let query_floor_ms = window_start_ms - 86_400_000;

    let rows = sqlx::query_as::<_, AnalyticsRow>(
        "SELECT kind, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata
         FROM events
         WHERE kind IN ('app_focus', 'screen_session', 'screen_state', 'steps', 'notification_summary', 'listen')
           AND start_utc_ms >= ? AND start_utc_ms < ?
         ORDER BY start_utc_ms ASC, id ASC;",
    )
    .bind(query_floor_ms)
    .bind(target_end_ms)
    .fetch_all(pool)
    .await?;

    let mut focus_ms_by_day: HashMap<Date, i64> = HashMap::new();
    let mut phone_ms_by_day: HashMap<Date, i64> = HashMap::new();
    let mut steps_by_day: HashMap<Date, f64> = HashMap::new();
    let mut late_screen_ms_by_wake_day: HashMap<Date, i64> = HashMap::new();

    let mut target_laptop_focus_ms = 0i64;
    let mut target_laptop_input_secs = 0i64;
    let mut target_phone_screen_ms = 0i64;
    let mut target_notifs = 0i64;
    let mut target_unlocks = 0i64;
    let mut target_screen_ons = 0i64;

    // Track continuous focus blocks and Dev intervals for target day.
    let mut target_focus_spans: Vec<(i64, i64, String, bool)> = Vec::new();
    let mut target_dev_spans: Vec<(i64, i64)> = Vec::new();
    let mut target_listens: Vec<i64> = Vec::new();

    // Helper: split any screen interval into late-night [22:00 prev .. 02:00 wake] attributed to wake_day.
    let mut credit_late_night = |s: i64, e: i64| {
        if e <= s {
            return;
        }
        let d_s = to_local_date(s, offset).unwrap_or(target_date);
        for candidate in [d_s, d_s.next_day().unwrap_or(d_s)] {
            let (cand_mid, _) = day_bounds_ms(candidate, offset);
            let ov = overlap_ms(s, e, cand_mid - 2 * 3_600_000, cand_mid + 2 * 3_600_000);
            if ov > 0 {
                *late_screen_ms_by_wake_day.entry(candidate).or_insert(0) += ov;
            }
        }
    };

    for row in rows {
        let ev_off = UtcOffset::from_whole_seconds(row.tz_offset_secs).unwrap_or(offset);
        let ev_date = to_local_date(row.start_utc_ms, ev_off);
        let meta = serde_json::from_str::<Value>(&row.metadata).ok();

        match row.kind.as_str() {
            "app_focus" => {
                let dur = row.end_utc_ms.saturating_sub(row.start_utc_ms);
                let is_idle = meta
                    .as_ref()
                    .and_then(|v| v.get("idle").and_then(Value::as_bool))
                    .unwrap_or(false);
                if !is_idle {
                    credit_late_night(row.start_utc_ms, row.end_utc_ms);
                }
                if let Some(d) = ev_date {
                    *focus_ms_by_day.entry(d).or_insert(0) += dur;
                }
                let ov = overlap_ms(row.start_utc_ms, row.end_utc_ms, target_start_ms, target_end_ms);
                if ov > 0 {
                    target_laptop_focus_ms += ov;
                    let cs = row.start_utc_ms.max(target_start_ms);
                    let ce = row.end_utc_ms.min(target_end_ms);
                    let app = meta
                        .as_ref()
                        .and_then(|v| v.get("app").and_then(Value::as_str))
                        .unwrap_or("app")
                        .to_owned();
                    if classify_laptop_app(&app) == "Dev" {
                        target_dev_spans.push((cs, ce));
                    }
                    if let Some(inp) = meta
                        .as_ref()
                        .and_then(|v| v.get("input_active_secs").and_then(Value::as_i64))
                    {
                        target_laptop_input_secs += inp;
                    }
                    target_focus_spans.push((cs, ce, app, is_idle));
                }
            }
            "screen_session" => {
                let dur = row.end_utc_ms.saturating_sub(row.start_utc_ms);
                credit_late_night(row.start_utc_ms, row.end_utc_ms);
                if let Some(d) = ev_date {
                    *phone_ms_by_day.entry(d).or_insert(0) += dur;
                }
                target_phone_screen_ms +=
                    overlap_ms(row.start_utc_ms, row.end_utc_ms, target_start_ms, target_end_ms);
            }
            "screen_state" => {
                if row.start_utc_ms >= target_start_ms && row.start_utc_ms < target_end_ms {
                    match meta.as_ref().and_then(|v| v.get("state").and_then(Value::as_str)) {
                        Some("unlocked") => target_unlocks += 1,
                        Some("screen_on") => target_screen_ons += 1,
                        _ => {}
                    }
                }
            }
            "steps" => {
                if let Some(d) = ev_date {
                    *steps_by_day.entry(d).or_insert(0.0) += row.value.unwrap_or(0.0).max(0.0);
                }
            }
            "notification_summary" => {
                if row.start_utc_ms >= target_start_ms && row.start_utc_ms < target_end_ms {
                    target_notifs += row.value.unwrap_or(0.0).max(0.0) as i64;
                }
            }
            "listen" => {
                if row.start_utc_ms >= target_start_ms && row.start_utc_ms < target_end_ms {
                    target_listens.push(row.start_utc_ms);
                }
            }
            _ => {}
        }
    }

    // 1. Compute continuous deep focus blocks (>= 25m active laptop spans, <= 60s switch gap).
    let mut deep_focus_blocks = 0usize;
    let mut deep_focus_ms = 0i64;
    let mut longest_focus_streak_ms = 0i64;
    let mut longest_focus_app: Option<String> = None;

    let mut cur_start: Option<i64> = None;
    let mut cur_end = 0i64;
    let mut cur_active_ms = 0i64;
    let mut cur_app_ms: HashMap<String, i64> = HashMap::new();

    let finish_block = |active_ms: i64,
                        app_ms: &HashMap<String, i64>,
                        blocks: &mut usize,
                        tot_ms: &mut i64,
                        max_ms: &mut i64,
                        max_app: &mut Option<String>| {
        if active_ms >= DEEP_FOCUS_MIN_MS {
            *blocks += 1;
            *tot_ms += active_ms;
        }
        if active_ms > *max_ms {
            *max_ms = active_ms;
            *max_app = app_ms
                .iter()
                .max_by_key(|(_, ms)| *ms)
                .map(|(app, _)| app.clone());
        }
    };

    for (s, e, app, is_idle) in target_focus_spans {
        if is_idle || e <= s {
            continue;
        }
        match cur_start {
            Some(_) if s <= cur_end.saturating_add(FOCUS_BRIDGE_GAP_MS) => {
                cur_end = cur_end.max(e);
                let dur = e - s;
                cur_active_ms += dur;
                *cur_app_ms.entry(app).or_insert(0) += dur;
            }
            Some(_) => {
                finish_block(
                    cur_active_ms,
                    &cur_app_ms,
                    &mut deep_focus_blocks,
                    &mut deep_focus_ms,
                    &mut longest_focus_streak_ms,
                    &mut longest_focus_app,
                );
                cur_start = Some(s);
                cur_end = e;
                cur_active_ms = e - s;
                cur_app_ms.clear();
                cur_app_ms.insert(app, e - s);
            }
            None => {
                cur_start = Some(s);
                cur_end = e;
                cur_active_ms = e - s;
                cur_app_ms.insert(app, e - s);
            }
        }
    }
    if cur_start.is_some() {
        finish_block(
            cur_active_ms,
            &cur_app_ms,
            &mut deep_focus_blocks,
            &mut deep_focus_ms,
            &mut longest_focus_streak_ms,
            &mut longest_focus_app,
        );
    }

    // 2. Music x Dev overlap (excluding likely_asleep listens by default)
    let music_total_listens_day = target_listens.len() as i64;
    let music_likely_asleep_listens_day = target_listens
        .iter()
        .filter(|&&ts| sleep::is_likely_asleep_timestamp(ts, &sleep_summary.nights))
        .count() as i64;

    let music_dev_listens_day = target_listens
        .iter()
        .filter(|&&ts| {
            (include_sleep_listens || !sleep::is_likely_asleep_timestamp(ts, &sleep_summary.nights))
                && target_dev_spans
                    .iter()
                    .any(|&(ds, de)| ts >= ds.saturating_sub(60_000) && ts <= de.saturating_add(60_000))
        })
        .count() as i64;

    // 3. Sleep map & rolling baselines
    let mut sleep_secs_by_day: BTreeMap<Date, i64> = BTreeMap::new();
    for n in &sleep_summary.nights {
        if let Ok(d) = Date::parse(&n.wake_day, &day_fmt) {
            *sleep_secs_by_day.entry(d).or_insert(0) += n.duration_secs;
        }
    }

    let prior_dates: Vec<Date> = (1..window_days)
        .map(|back| target_date - Duration::days(back))
        .collect();

    let today_focus_secs = target_laptop_focus_ms / 1000;
    let today_phone_secs = target_phone_screen_ms / 1000;
    let today_sleep_secs = sleep_secs_by_day.get(&target_date).copied().unwrap_or(0);
    let today_steps = steps_by_day.get(&target_date).copied().unwrap_or(0.0).round() as i64;

    let baselines = vec![
        compute_baseline(
            "Laptop Focus",
            "secs",
            today_focus_secs,
            prior_dates
                .iter()
                .map(|d| focus_ms_by_day.get(d).copied().unwrap_or(0) / 1000),
        ),
        compute_baseline(
            "Phone Screen",
            "secs",
            today_phone_secs,
            prior_dates
                .iter()
                .map(|d| phone_ms_by_day.get(d).copied().unwrap_or(0) / 1000),
        ),
        compute_baseline(
            "Sleep (est.)",
            "secs",
            today_sleep_secs,
            prior_dates
                .iter()
                .map(|d| sleep_secs_by_day.get(d).copied().unwrap_or(0)),
        ),
        compute_baseline(
            "Daily Steps",
            "steps",
            today_steps,
            prior_dates
                .iter()
                .map(|d| steps_by_day.get(d).copied().unwrap_or(0.0).round() as i64),
        ),
    ];

    let focus_input_ratio_pct = if today_focus_secs >= 60 && target_laptop_input_secs > 0 {
        Some(
            ((target_laptop_input_secs as f64 / today_focus_secs as f64) * 100.0)
                .round()
                .clamp(0.0, 100.0) as i64,
        )
    } else {
        None
    };

    let phone_unlocks_day = if target_unlocks > 0 {
        target_unlocks
    } else {
        target_screen_ons
    };
    let notifications_per_active_hour = if today_phone_secs >= 600 && target_notifs > 0 {
        let rate = target_notifs as f64 / (today_phone_secs as f64 / 3600.0);
        Some((rate * 10.0).round() / 10.0)
    } else {
        None
    };

    let last_night_late_screen_secs = late_screen_ms_by_wake_day
        .get(&target_date)
        .copied()
        .unwrap_or(0)
        / 1000;
    let next_date = target_date.next_day().unwrap_or(target_date);
    let tonight_late_screen_secs = late_screen_ms_by_wake_day
        .get(&next_date)
        .copied()
        .unwrap_or(0)
        / 1000;

    // 4. Deterministic human-readable insights
    let mut insights = Vec::new();

    if deep_focus_blocks > 0 || longest_focus_streak_ms >= 60_000 {
        let app_note = longest_focus_app
            .as_deref()
            .map(|a| format!(" (peaked in {a})"))
            .unwrap_or_default();
        let ratio_note = focus_input_ratio_pct
            .map(|p| format!(" · {p}% active input"))
            .unwrap_or_default();
        insights.push(AnalyticsInsight {
            id: "deep_focus".to_owned(),
            headline: if deep_focus_blocks > 0 {
                format!("{deep_focus_blocks} deep focus block(s) >= 25m")
            } else {
                format!(
                    "Longest unbroken session: {}",
                    format_duration(longest_focus_streak_ms)
                )
            },
            detail: format!(
                "Longest streak {}{app_note}{ratio_note}.",
                format_duration(longest_focus_streak_ms)
            ),
            tone: if deep_focus_blocks >= 2 {
                "positive".to_owned()
            } else {
                "neutral".to_owned()
            },
        });
    }

    // Late-night screen vs sleep cross-signal check across multi-day window
    let mut high_late_sleeps = Vec::new();
    let mut low_late_sleeps = Vec::new();
    for (wake_d, &slp) in &sleep_secs_by_day {
        let late_s = late_screen_ms_by_wake_day
            .get(wake_d)
            .copied()
            .unwrap_or(0)
            / 1000;
        if late_s >= HIGH_LATE_SCREEN_SECS {
            high_late_sleeps.push(slp);
        } else {
            low_late_sleeps.push(slp);
        }
    }
    let mut well_rested_focus = Vec::new();
    let mut short_rest_focus = Vec::new();
    for (wake_d, &slp_s) in &sleep_secs_by_day {
        if slp_s <= 0 {
            continue;
        }
        let f_s = focus_ms_by_day.get(wake_d).copied().unwrap_or(0) / 1000;
        if slp_s >= 7 * 3600 {
            well_rested_focus.push(f_s);
        } else {
            short_rest_focus.push(f_s);
        }
    }
    if well_rested_focus.len() >= 2 && short_rest_focus.len() >= 2 {
        let avg_well = well_rested_focus.iter().sum::<i64>() / well_rested_focus.len() as i64;
        let avg_short = short_rest_focus.iter().sum::<i64>() / short_rest_focus.len() as i64;
        insights.push(AnalyticsInsight {
            id: "sleep_focus_correlation".to_owned(),
            headline: format!(
                "7h+ sleep days avg {} focus vs {} after <7h",
                format_duration(avg_well * 1000),
                format_duration(avg_short * 1000)
            ),
            detail: format!(
                "Across {} well-rested vs {} shorter-sleep days over {}d.",
                well_rested_focus.len(),
                short_rest_focus.len(),
                window_days
            ),
            tone: if avg_well > avg_short + 1800 {
                "positive".to_owned()
            } else {
                "neutral".to_owned()
            },
        });
    }

    if high_late_sleeps.len() >= 2 && low_late_sleeps.len() >= 2 {
        let avg_hi = high_late_sleeps.iter().sum::<i64>() / high_late_sleeps.len() as i64;
        let avg_lo = low_late_sleeps.iter().sum::<i64>() / low_late_sleeps.len() as i64;
        insights.push(AnalyticsInsight {
            id: "late_screen_sleep_pattern".to_owned(),
            headline: format!(
                "Late-screen nights avg {} sleep vs {} on calm nights",
                format_duration(avg_hi * 1000),
                format_duration(avg_lo * 1000)
            ),
            detail: format!(
                "Across {} high-screen (>=45m after 22:00) vs {} calm nights over {}d.",
                high_late_sleeps.len(),
                low_late_sleeps.len(),
                window_days
            ),
            tone: if avg_hi + 20 * 60 < avg_lo {
                "warn".to_owned()
            } else {
                "neutral".to_owned()
            },
        });
    } else if last_night_late_screen_secs > 0 || today_sleep_secs > 0 {
        insights.push(AnalyticsInsight {
            id: "late_screen_night".to_owned(),
            headline: if last_night_late_screen_secs >= HIGH_LATE_SCREEN_SECS {
                format!(
                    "{} screen time after 22:00 last night",
                    format_duration(last_night_late_screen_secs * 1000)
                )
            } else {
                format!(
                    "Calm pre-sleep wind-down ({} after 22:00)",
                    format_duration(last_night_late_screen_secs * 1000)
                )
            },
            detail: if today_sleep_secs > 0 {
                format!("Followed by ~{} estimated sleep.", format_duration(today_sleep_secs * 1000))
            } else {
                "Collecting multi-night data to compute sleep impact.".to_owned()
            },
            tone: if last_night_late_screen_secs >= HIGH_LATE_SCREEN_SECS {
                "warn".to_owned()
            } else {
                "positive".to_owned()
            },
        });
    }

    if phone_unlocks_day > 0 || target_notifs > 0 {
        let rate_str = notifications_per_active_hour
            .map(|r| format!(" ({r:.1}/hr active screen)"))
            .unwrap_or_default();
        insights.push(AnalyticsInsight {
            id: "pickups_notifications".to_owned(),
            headline: format!("{phone_unlocks_day} phone pickups · {target_notifs} alerts"),
            detail: format!("Total interruption load for {target_day_str}{rate_str}."),
            tone: "neutral".to_owned(),
        });
    }

    if music_dev_listens_day > 0 {
        insights.push(AnalyticsInsight {
            id: "music_dev_overlap".to_owned(),
            headline: format!("{music_dev_listens_day} tracks played during Dev sessions"),
            detail: "ListenBrainz timestamps overlapped active coding windows.".to_owned(),
            tone: "positive".to_owned(),
        });
    }

    Ok(AnalyticsSummaryResponse {
        day: target_day_str,
        window_days,
        tz_offset_secs,
        deep_focus_blocks,
        deep_focus_secs: deep_focus_ms / 1000,
        longest_focus_streak_secs: longest_focus_streak_ms / 1000,
        longest_focus_app,
        focus_input_ratio_pct,
        phone_unlocks_day,
        notifications_per_active_hour,
        music_dev_listens_day,
        music_total_listens_day,
        music_likely_asleep_listens_day,
        include_sleep_listens,
        last_night_late_screen_secs,
        tonight_late_screen_secs,
        baselines,
        insights,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[tokio::test]
    async fn analytics_detects_deep_focus_late_screen_pickups_music_overlap_and_baselines() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_analytics_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();

        let tz = 19_800i32;
        let offset = UtcOffset::from_whole_seconds(tz).unwrap();
        let today = to_local_date(devices::now_utc_ms(), offset).unwrap();
        let (today_start, _) = day_bounds_ms(today, offset);
        let yesterday_start = today_start - 86_400_000;

        sqlx::query(
            "INSERT INTO devices (id, name, kind, token_hash, token_prefix, created_at_utc_ms)
             VALUES ('dl', 'g15', 'laptop', 'h1', 'p1', 1000),
                    ('dp', 'a33', 'phone',  'h2', 'p2', 1000);",
        )
        .execute(&pool)
        .await
        .unwrap();

        let ins = |id: &str, rid: &str, dev: Option<&str>, src: &str, kind: &str, s: i64, e: i64, val: Option<f64>, meta: &str| {
            let pool = &pool;
            let id = id.to_owned();
            let rid = rid.to_owned();
            let dev = dev.map(str::to_owned);
            let src = src.to_owned();
            let kind = kind.to_owned();
            let meta = meta.to_owned();
            async move {
                sqlx::query(
                    "INSERT INTO raw_events (id, source, external_id, received_at_utc_ms, payload)
                     VALUES (?, ?, ?, ?, '{}');",
                )
                .bind(&rid)
                .bind(&src)
                .bind(&id)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();

                sqlx::query(
                    "INSERT INTO events (id, raw_event_id, device_id, source, kind, external_id, start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
                )
                .bind(&id)
                .bind(&rid)
                .bind(dev)
                .bind(&src)
                .bind(&kind)
                .bind(&id)
                .bind(s)
                .bind(e)
                .bind(tz)
                .bind(val)
                .bind(&meta)
                .bind(e)
                .execute(pool)
                .await
                .unwrap();
            }
        };

        // Yesterday baseline: 1h laptop focus, 2000 steps, and 50m late screen at 22:30 -> 23:20.
        ins(
            "y1",
            "ry1",
            Some("dl"),
            "laptop",
            "app_focus",
            yesterday_start + 10 * 3_600_000,
            yesterday_start + 11 * 3_600_000,
            Some(3600.0),
            "{\"app\":\"Code.exe\",\"input_active_secs\":2400}",
        )
        .await;
        ins(
            "y2",
            "ry2",
            Some("dp"),
            "phone",
            "steps",
            yesterday_start,
            yesterday_start + 3_600_000,
            Some(2000.0),
            "{\"origin_package\":\"com.sec.android.app.shealth\",\"granularity\":\"daily\"}",
        )
        .await;
        ins(
            "y3",
            "ry3",
            Some("dp"),
            "phone",
            "screen_session",
            today_start - 90 * 60_000, // 22:30 yesterday
            today_start - 40 * 60_000, // 23:20 yesterday (50m late night)
            Some(3000.0),
            "{\"package\":\"com.instagram.android\",\"app\":\"Instagram\"}",
        )
        .await;

        // Today: 30m uninterrupted Dev block (20m Code.exe + 30s gap + 10m Code.exe)
        ins(
            "t1",
            "rt1",
            Some("dl"),
            "laptop",
            "app_focus",
            today_start + 9 * 3_600_000,
            today_start + 9 * 3_600_000 + 20 * 60_000,
            Some(1200.0),
            "{\"app\":\"Code.exe\",\"input_active_secs\":900}",
        )
        .await;
        ins(
            "t2",
            "rt2",
            Some("dl"),
            "laptop",
            "app_focus",
            today_start + 9 * 3_600_000 + 20 * 60_000 + 30_000,
            today_start + 9 * 3_600_000 + 30 * 60_000 + 30_000,
            Some(600.0),
            "{\"app\":\"Code.exe\",\"input_active_secs\":450}",
        )
        .await;
        // ListenBrainz track inside Dev window
        ins(
            "t3",
            "rt3",
            None,
            "listenbrainz",
            "listen",
            today_start + 9 * 3_600_000 + 10 * 60_000,
            today_start + 9 * 3_600_000 + 13 * 60_000,
            Some(180.0),
            "{\"track_name\":\"Nutshell\",\"artist_name\":\"Alice In Chains\"}",
        )
        .await;
        // Phone unlocks + alerts + 4000 steps today
        ins(
            "t4",
            "rt4",
            Some("dp"),
            "phone",
            "screen_state",
            today_start + 8 * 3_600_000,
            today_start + 8 * 3_600_000,
            None,
            "{\"state\":\"unlocked\",\"reason\":\"usage_events\"}",
        )
        .await;
        ins(
            "t5",
            "rt5",
            Some("dp"),
            "phone",
            "notification_summary",
            today_start + 8 * 3_600_000,
            today_start + 9 * 3_600_000,
            Some(6.0),
            "{\"package\":\"com.whatsapp\",\"app\":\"WhatsApp\",\"count\":6}",
        )
        .await;
        ins(
            "t6",
            "rt6",
            Some("dp"),
            "phone",
            "steps",
            today_start,
            today_start + 9 * 3_600_000,
            Some(4000.0),
            "{\"origin_package\":\"com.sec.android.app.shealth\",\"granularity\":\"daily\"}",
        )
        .await;

        let res = compute_cross_signal_analytics_opts(&pool, None, 14, false)
            .await
            .unwrap();
        assert_eq!(res.deep_focus_blocks, 1);
        assert_eq!(res.longest_focus_streak_secs, 30 * 60);
        assert_eq!(res.longest_focus_app.as_deref(), Some("Code.exe"));
        assert_eq!(res.focus_input_ratio_pct, Some(75)); // 1350 / 1800
        assert_eq!(res.music_dev_listens_day, 1);
        assert_eq!(res.phone_unlocks_day, 1);
        assert_eq!(res.last_night_late_screen_secs, 50 * 60);

        let steps_base = res
            .baselines
            .iter()
            .find(|b| b.label == "Daily Steps")
            .unwrap();
        assert_eq!(steps_base.today_value, 4000);
        assert_eq!(steps_base.baseline_avg, 2000);
        assert_eq!(steps_base.delta_pct, Some(100));

        assert!(res.insights.iter().any(|i| i.id == "deep_focus"));
        assert!(res.insights.iter().any(|i| i.id == "music_dev_overlap"));

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
