use std::{fmt, time::Duration};

use reqwest::Client;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use time::{Date, OffsetDateTime, PrimitiveDateTime, UtcOffset, format_description};
use tokio::sync::watch;
use ulid::Ulid;

use crate::devices;

pub const CONNECTOR_NAME: &str = "calendar";
pub const DEFAULT_POLL_SECS: u64 = 900;
pub const DEFAULT_TZ_OFFSET_SECS: i32 = 19800;

#[derive(Clone)]
pub struct CalendarConfig {
    pub ics_url: String,
    pub hide_titles: bool,
    pub poll_interval: Duration,
    pub tz_offset_secs: i32,
}

impl fmt::Debug for CalendarConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarConfig")
            .field("ics_url", &"[REDACTED]")
            .field("hide_titles", &self.hide_titles)
            .field("poll_interval", &self.poll_interval)
            .field("tz_offset_secs", &self.tz_offset_secs)
            .finish()
    }
}

impl CalendarConfig {
    pub fn from_env() -> Result<Option<Self>, String> {
        let ics_url = std::env::var("GCAL_ICS_URL").unwrap_or_default().trim().to_owned();
        if ics_url.is_empty() {
            return Ok(None);
        }
        let hide_titles = std::env::var("GCAL_HIDE_TITLES")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        let poll_secs = std::env::var("GCAL_POLL_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_POLL_SECS)
            .max(60);
        let tz_offset_secs = std::env::var("GCAL_TZ_OFFSET_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(DEFAULT_TZ_OFFSET_SECS);
        Ok(Some(Self {
            ics_url,
            hide_titles,
            poll_interval: Duration::from_secs(poll_secs),
            tz_offset_secs,
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCalendarBlock {
    pub external_id: String,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub title: String,
    pub is_all_day: bool,
    pub response_status: String,
}

pub fn parse_ics_events(
    raw_ics: &str,
    tz_offset_secs: i32,
    hide_titles: bool,
    window_start_ms: i64,
    window_end_ms: i64,
) -> Vec<ParsedCalendarBlock> {
    let unfolded = unfold_ics_lines(raw_ics);
    let mut out = Vec::new();
    let mut in_event = false;
    let mut uid = String::new();
    let mut dtstart_raw = String::new();
    let mut dtend_raw = String::new();
    let mut summary = String::new();
    let mut status = String::new();

    for line in unfolded {
        let trimmed = line.trim();
        if trimmed == "BEGIN:VEVENT" {
            in_event = true;
            uid.clear();
            dtstart_raw.clear();
            dtend_raw.clear();
            summary.clear();
            status.clear();
            continue;
        }
        if trimmed == "END:VEVENT" {
            if in_event && !status.eq_ignore_ascii_case("CANCELLED") {
                if let Some((start_ms, all_day)) = parse_ics_timestamp(&dtstart_raw, tz_offset_secs) {
                    let end_ms = parse_ics_timestamp(&dtend_raw, tz_offset_secs)
                        .map(|(ms, _)| ms)
                        .unwrap_or_else(|| {
                            if all_day {
                                start_ms + 86_400_000
                            } else {
                                start_ms + 1_800_000
                            }
                        })
                        .max(start_ms);
                    if end_ms >= window_start_ms && start_ms <= window_end_ms && end_ms > start_ms {
                        let title = if hide_titles || summary.trim().is_empty() {
                            "Busy".to_owned()
                        } else {
                            summary.trim().chars().take(120).collect()
                        };
                        let key_src = if uid.trim().is_empty() {
                            format!("{start_ms}:{title}")
                        } else {
                            uid.trim().to_owned()
                        };
                        let hash = short_hash(&key_src);
                        out.push(ParsedCalendarBlock {
                            external_id: format!("gcal:{hash}:{start_ms}"),
                            start_utc_ms: start_ms,
                            end_utc_ms: end_ms,
                            title,
                            is_all_day: all_day,
                            response_status: "accepted".to_owned(),
                        });
                    }
                }
            }
            in_event = false;
            continue;
        }
        if !in_event {
            continue;
        }
        let Some((key_part, val_part)) = trimmed.split_once(':') else {
            continue;
        };
        let prop = key_part.split(';').next().unwrap_or("").trim();
        match prop {
            "UID" => uid = val_part.to_owned(),
            "DTSTART" => dtstart_raw = val_part.to_owned(),
            "DTEND" => dtend_raw = val_part.to_owned(),
            "SUMMARY" => summary = unescape_ics_text(val_part),
            "STATUS" => status = val_part.to_owned(),
            _ => {}
        }
    }
    out
}

fn unfold_ics_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
            }
        } else {
            lines.push(line.to_owned());
        }
    }
    lines
}

fn unescape_ics_text(raw: &str) -> String {
    raw.replace("\\,", ",")
        .replace("\\;", ";")
        .replace("\\n", " ")
        .replace("\\\\", "\\")
}

fn parse_ics_timestamp(raw: &str, tz_offset_secs: i32) -> Option<(i64, bool)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let offset = UtcOffset::from_whole_seconds(tz_offset_secs).unwrap_or(UtcOffset::UTC);
    if s.len() == 8 && s.chars().all(|c| c.is_ascii_digit()) {
        let fmt = format_description::parse_borrowed::<2>("[year][month][day]").ok()?;
        let date = Date::parse(s, &fmt).ok()?;
        let dt = date.with_hms(0, 0, 0).ok()?.assume_offset(offset);
        return Some(((dt.unix_timestamp_nanos() / 1_000_000) as i64, true));
    }
    let is_utc = s.ends_with('Z');
    let bare = s.trim_end_matches('Z');
    let fmt = format_description::parse_borrowed::<2>("[year][month][day]T[hour][minute][second]").ok()?;
    let pdt = PrimitiveDateTime::parse(bare, &fmt).ok()?;
    let dt: OffsetDateTime = if is_utc {
        pdt.assume_utc()
    } else {
        pdt.assume_offset(offset)
    };
    Some(((dt.unix_timestamp_nanos() / 1_000_000) as i64, false))
}

fn short_hash(raw: &str) -> String {
    use std::fmt::Write;
    let digest = Sha256::digest(raw.as_bytes());
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub async fn upsert_calendar_blocks(
    pool: &SqlitePool,
    tz_offset_secs: i32,
    blocks: &[ParsedCalendarBlock],
) -> Result<usize, sqlx::Error> {
    let now_ms = devices::now_utc_ms();
    let mut tx = pool.begin().await?;
    let mut accepted = 0usize;

    for b in blocks {
        let meta = json!({
            "title": b.title,
            "response_status": b.response_status,
            "is_all_day": b.is_all_day,
            "calendar_id": "primary",
        });
        let meta_str = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".to_owned());
        let raw_id = Ulid::new().to_string();
        let ev_id = Ulid::new().to_string();
        let duration_secs = (b.end_utc_ms - b.start_utc_ms) as f64 / 1000.0;

        let updated = sqlx::query(
            "UPDATE events
             SET end_utc_ms = ?, value = ?, metadata = ?
             WHERE source = ? AND kind = 'calendar_block' AND external_id = ?;",
        )
        .bind(b.end_utc_ms)
        .bind(duration_secs)
        .bind(&meta_str)
        .bind(CONNECTOR_NAME)
        .bind(&b.external_id)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            sqlx::query(
                "INSERT INTO raw_events (id, source, external_id, received_at_utc_ms, payload)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT DO NOTHING;",
            )
            .bind(&raw_id)
            .bind(CONNECTOR_NAME)
            .bind(&b.external_id)
            .bind(now_ms)
            .bind(&meta_str)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO events (
                    id, raw_event_id, source, kind, external_id,
                    start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms
                 )
                 VALUES (?, ?, ?, 'calendar_block', ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT DO NOTHING;",
            )
            .bind(&ev_id)
            .bind(&raw_id)
            .bind(CONNECTOR_NAME)
            .bind(&b.external_id)
            .bind(b.start_utc_ms)
            .bind(b.end_utc_ms)
            .bind(tz_offset_secs)
            .bind(duration_secs)
            .bind(&meta_str)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;
        }
        accepted += 1;
    }

    sqlx::query(
        "INSERT INTO connector_state (connector, backfill_done, last_success_utc_ms, last_error, updated_at_utc_ms)
         VALUES (?, 1, ?, NULL, ?)
         ON CONFLICT(connector) DO UPDATE SET
            backfill_done = 1,
            last_success_utc_ms = excluded.last_success_utc_ms,
            last_error = NULL,
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(CONNECTOR_NAME)
    .bind(now_ms)
    .bind(now_ms)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(accepted)
}

async fn sync_once(pool: &SqlitePool, client: &Client, cfg: &CalendarConfig) -> Result<usize, String> {
    let resp = client
        .get(&cfg.ics_url)
        .send()
        .await
        .map_err(|e| format!("Calendar fetch failed: {}", e.without_url()))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("Calendar HTTP {}", status.as_u16()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Calendar read failed: {}", e.without_url()))?;
    let now_ms = devices::now_utc_ms();
    let blocks = parse_ics_events(
        &body,
        cfg.tz_offset_secs,
        cfg.hide_titles,
        now_ms - 7 * 86_400_000,
        now_ms + 2 * 86_400_000,
    );
    upsert_calendar_blocks(pool, cfg.tz_offset_secs, &blocks)
        .await
        .map_err(|e| format!("Calendar DB write failed: {e}"))
}

pub fn spawn_poller(
    pool: SqlitePool,
    cfg: CalendarConfig,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = match Client::builder().timeout(Duration::from_secs(20)).build() {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "failed to create Calendar HTTP client");
                return;
            }
        };
        tracing::info!(poll_secs = cfg.poll_interval.as_secs(), "starting Calendar ICS poller");
        loop {
            match sync_once(&pool, &client, &cfg).await {
                Ok(blocks) => tracing::debug!(blocks, "Calendar sync completed"),
                Err(err) => {
                    let now_ms = devices::now_utc_ms();
                    let _ = sqlx::query(
                        "INSERT INTO connector_state (connector, last_error, updated_at_utc_ms)
                         VALUES (?, ?, ?)
                         ON CONFLICT(connector) DO UPDATE SET
                            last_error = excluded.last_error,
                            updated_at_utc_ms = excluded.updated_at_utc_ms;",
                    )
                    .bind(CONNECTOR_NAME)
                    .bind(&err)
                    .bind(now_ms)
                    .execute(&pool)
                    .await;
                    tracing::warn!(error = %err, "Calendar sync failed");
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(cfg.poll_interval) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[tokio::test]
    async fn ics_parser_handles_utc_all_day_folded_and_hide_titles() {
        let sample = concat!(
            "BEGIN:VCALENDAR\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:evt-1\r\n",
            "DTSTART:20261209T040000Z\r\n",
            "DTEND:20261209T050000Z\r\n",
            "SUMMARY:Architecture\r\n",
            "  Review\\, Phase 5\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:evt-2\r\n",
            "DTSTART;VALUE=DATE:20261209\r\n",
            "DTEND;VALUE=DATE:20261210\r\n",
            "SUMMARY:Focus Day\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:evt-3\r\n",
            "DTSTART:20261209T060000Z\r\n",
            "DTEND:20261209T070000Z\r\n",
            "STATUS:CANCELLED\r\n",
            "SUMMARY:Cancelled\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );

        let blocks = parse_ics_events(sample, 19800, false, 0, i64::MAX);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].title, "Architecture Review, Phase 5");
        assert!(!blocks[0].is_all_day);
        assert_eq!(blocks[1].title, "Focus Day");
        assert!(blocks[1].is_all_day);

        let hidden = parse_ics_events(sample, 19800, true, 0, i64::MAX);
        assert_eq!(hidden[0].title, "Busy");

        let pool = db::open_pool(std::path::Path::new(":memory:")).await.unwrap();
        upsert_calendar_blocks(&pool, 19800, &blocks).await.unwrap();
        upsert_calendar_blocks(&pool, 19800, &blocks).await.unwrap();
        let count: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM events WHERE kind = 'calendar_block';")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count.0, 2);
    }
}
