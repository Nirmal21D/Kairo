use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    time::Duration,
};

use reqwest::{Client, header};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use time::{Date, OffsetDateTime, UtcOffset, format_description};
use tokio::sync::watch;
use ulid::Ulid;

use crate::devices;

pub const CONNECTOR_NAME: &str = "github";
pub const DEFAULT_API_URL: &str = "https://api.github.com";
pub const DEFAULT_POLL_SECS: u64 = 900;
pub const DEFAULT_TZ_OFFSET_SECS: i32 = 19800;

#[derive(Clone)]
pub struct GitHubConfig {
    pub username: String,
    pub token: Option<String>,
    pub api_url: String,
    pub poll_interval: Duration,
    pub tz_offset_secs: i32,
}

impl fmt::Debug for GitHubConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubConfig")
            .field("username", &self.username)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("api_url", &self.api_url)
            .field("poll_interval", &self.poll_interval)
            .field("tz_offset_secs", &self.tz_offset_secs)
            .finish()
    }
}

impl GitHubConfig {
    pub fn from_env() -> Result<Option<Self>, String> {
        let user = std::env::var("GITHUB_USER").unwrap_or_default().trim().to_owned();
        if user.is_empty() {
            return Ok(None);
        }
        let token = std::env::var("GITHUB_TOKEN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let api_url = std::env::var("GITHUB_API_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_API_URL.to_owned());
        let poll_secs = std::env::var("GITHUB_POLL_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_POLL_SECS)
            .max(60);
        let tz_offset_secs = std::env::var("GITHUB_TZ_OFFSET_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(DEFAULT_TZ_OFFSET_SECS);
        Ok(Some(Self {
            username: user,
            token,
            api_url,
            poll_interval: Duration::from_secs(poll_secs),
            tz_offset_secs,
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyCodeActivity {
    pub day: String,
    pub day_start_utc_ms: i64,
    pub day_end_utc_ms: i64,
    pub commits: i64,
    pub prs_opened: i64,
    pub prs_merged: i64,
    pub repos_count: i64,
}

pub fn aggregate_github_events(events: &[Value], tz_offset_secs: i32) -> Vec<DailyCodeActivity> {
    #[derive(Default)]
    struct Acc {
        commits: i64,
        prs_opened: i64,
        prs_merged: i64,
        repos: HashSet<String>,
    }

    let offset = UtcOffset::from_whole_seconds(tz_offset_secs).unwrap_or(UtcOffset::UTC);
    let rfc3339 = format_description::well_known::Rfc3339;
    let day_fmt = format_description::parse_borrowed::<2>("[year]-[month]-[day]").unwrap();
    let mut by_day: BTreeMap<Date, Acc> = BTreeMap::new();

    for ev in events {
        let Some(created_str) = ev.get("created_at").and_then(Value::as_str) else {
            continue;
        };
        let Ok(dt) = OffsetDateTime::parse(created_str, &rfc3339) else {
            continue;
        };
        let local_date = dt.to_offset(offset).date();
        let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
        let repo = ev
            .get("repo")
            .and_then(|r| r.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let acc = by_day.entry(local_date).or_default();
        match ev_type {
            "PushEvent" => {
                let commits = ev
                    .get("payload")
                    .and_then(|p| p.get("size").and_then(Value::as_i64))
                    .or_else(|| {
                        ev.get("payload")
                            .and_then(|p| p.get("commits"))
                            .and_then(Value::as_array)
                            .map(|a| a.len() as i64)
                    })
                    .unwrap_or(0)
                    .max(0);
                acc.commits += commits;
                if commits > 0
                    && let Some(r) = repo
                {
                    acc.repos.insert(r.to_owned());
                }
            }
            "PullRequestEvent" => {
                let action = ev
                    .get("payload")
                    .and_then(|p| p.get("action"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let merged = ev
                    .get("payload")
                    .and_then(|p| p.get("pull_request"))
                    .and_then(|pr| pr.get("merged"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if action == "opened" {
                    acc.prs_opened += 1;
                    if let Some(r) = repo {
                        acc.repos.insert(r.to_owned());
                    }
                } else if action == "closed" && merged {
                    acc.prs_merged += 1;
                    if let Some(r) = repo {
                        acc.repos.insert(r.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    by_day
        .into_iter()
        .filter(|(_, acc)| acc.commits > 0 || acc.prs_opened > 0 || acc.prs_merged > 0)
        .map(|(date, acc)| {
            let start = date
                .with_hms(0, 0, 0)
                .unwrap()
                .assume_offset(offset);
            let start_ms = (start.unix_timestamp_nanos() / 1_000_000) as i64;
            let end_ms = start_ms + 86_400_000;
            DailyCodeActivity {
                day: date.format(&day_fmt).unwrap_or_default(),
                day_start_utc_ms: start_ms,
                day_end_utc_ms: end_ms,
                commits: acc.commits,
                prs_opened: acc.prs_opened,
                prs_merged: acc.prs_merged,
                repos_count: acc.repos.len() as i64,
            }
        })
        .collect()
}

pub async fn upsert_code_activity(
    pool: &SqlitePool,
    username: &str,
    tz_offset_secs: i32,
    days: &[DailyCodeActivity],
) -> Result<usize, sqlx::Error> {
    let now_ms = devices::now_utc_ms();
    let mut tx = pool.begin().await?;
    let mut written = 0usize;

    for d in days {
        let external_id = format!("github:{}:{}", username, d.day);
        let meta = json!({
            "provider": "github",
            "commits": d.commits,
            "prs_opened": d.prs_opened,
            "prs_merged": d.prs_merged,
            "repos_count": d.repos_count,
        });
        let meta_str = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".to_owned());
        let raw_id = Ulid::new().to_string();
        let ev_id = Ulid::new().to_string();

        let updated = sqlx::query(
            "UPDATE events
             SET value = ?, metadata = ?, end_utc_ms = ?
             WHERE source = ? AND kind = 'code_activity' AND external_id = ?;",
        )
        .bind(d.commits as f64)
        .bind(&meta_str)
        .bind(d.day_end_utc_ms)
        .bind(CONNECTOR_NAME)
        .bind(&external_id)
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
            .bind(&external_id)
            .bind(now_ms)
            .bind(&meta_str)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO events (
                    id, raw_event_id, source, kind, external_id,
                    start_utc_ms, end_utc_ms, tz_offset_secs, value, metadata, created_at_utc_ms
                 )
                 VALUES (?, ?, ?, 'code_activity', ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT DO NOTHING;",
            )
            .bind(&ev_id)
            .bind(&raw_id)
            .bind(CONNECTOR_NAME)
            .bind(&external_id)
            .bind(d.day_start_utc_ms)
            .bind(d.day_end_utc_ms)
            .bind(tz_offset_secs)
            .bind(d.commits as f64)
            .bind(&meta_str)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;
        }
        written += 1;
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
    Ok(written)
}

async fn sync_once(pool: &SqlitePool, client: &Client, cfg: &GitHubConfig) -> Result<usize, String> {
    let mut all_events = Vec::new();
    for page in 1..=3 {
        let url = format!("{}/users/{}/events?per_page=100&page={page}", cfg.api_url, cfg.username);
        let mut req = client
            .get(&url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(
                header::USER_AGENT,
                format!("Kairo/{}", env!("CARGO_PKG_VERSION")),
            );
        if let Some(tok) = &cfg.token {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| format!("GitHub request failed: {}", e.without_url()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("GitHub HTTP {}", status.as_u16()));
        }
        let page_events: Vec<Value> = resp
            .json()
            .await
            .map_err(|e| format!("GitHub JSON decode failed: {e}"))?;
        let count = page_events.len();
        all_events.extend(page_events);
        if count < 100 {
            break;
        }
    }

    let days = aggregate_github_events(&all_events, cfg.tz_offset_secs);
    upsert_code_activity(pool, &cfg.username, cfg.tz_offset_secs, &days)
        .await
        .map_err(|e| format!("GitHub DB write failed: {e}"))
}

pub fn spawn_poller(
    pool: SqlitePool,
    cfg: GitHubConfig,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = match Client::builder().timeout(Duration::from_secs(20)).build() {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "failed to create GitHub HTTP client");
                return;
            }
        };
        tracing::info!(user = %cfg.username, poll_secs = cfg.poll_interval.as_secs(), "starting GitHub poller");
        loop {
            match sync_once(&pool, &client, &cfg).await {
                Ok(days) => {
                    tracing::debug!(days, "GitHub sync completed");
                }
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
                    tracing::warn!(error = %err, "GitHub sync failed");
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
    async fn github_aggregator_and_idempotent_upsert() {
        let events = vec![
            json!({
                "type": "PushEvent",
                "created_at": "2026-12-08T20:00:00Z", // 2026-12-09 01:30 IST
                "repo": {"name": "example-user/telemetry"},
                "payload": {"size": 3}
            }),
            json!({
                "type": "PullRequestEvent",
                "created_at": "2026-12-09T10:00:00Z",
                "repo": {"name": "example-user/other"},
                "payload": {"action": "opened", "pull_request": {"merged": false}}
            }),
            json!({
                "type": "PullRequestEvent",
                "created_at": "2026-12-09T11:00:00Z",
                "repo": {"name": "example-user/other"},
                "payload": {"action": "closed", "pull_request": {"merged": true}}
            }),
        ];

        let days = aggregate_github_events(&events, 19800);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].day, "2026-12-09");
        assert_eq!(days[0].commits, 3);
        assert_eq!(days[0].prs_opened, 1);
        assert_eq!(days[0].prs_merged, 1);
        assert_eq!(days[0].repos_count, 2);

        let pool = db::open_pool(std::path::Path::new(":memory:")).await.unwrap();
        upsert_code_activity(&pool, "example-user", 19800, &days)
            .await
            .unwrap();
        let updated = DailyCodeActivity {
            commits: 5,
            ..days[0].clone()
        };
        upsert_code_activity(&pool, "example-user", 19800, &[updated])
            .await
            .unwrap();

        let (cnt, val): (i64, f64) =
            sqlx::query_as("SELECT COUNT(*), MAX(value) FROM events WHERE kind = 'code_activity';")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(cnt, 1);
        assert_eq!(val, 5.0);
    }
}
