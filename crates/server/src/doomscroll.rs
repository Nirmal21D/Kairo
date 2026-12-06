//! Server-side doomscroll detection derived from `screen_session` events.
//! Configuration defaults (editable starter package list & 20-minute threshold) can be
//! overridden via env (`DOOMSCROLL_PACKAGES`, `DOOMSCROLL_THRESHOLD_MINS`) or query params.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};

use crate::devices;

pub const DEFAULT_DOOMSCROLL_THRESHOLD_MINS: i64 = 20;
pub const DOOMSCROLL_BRIDGE_GAP_MS: i64 = 60_000;

/// Default active infinite-feed Android packages (Instagram, Reddit, X, Facebook).
/// YouTube (`com.google.android.youtube`) is intentionally optional / off by default.
pub const DEFAULT_FEED_PACKAGES: &[&str] = &[
    "com.instagram.android",
    "com.reddit.frontpage",
    "com.twitter.android",
    "com.facebook.katana",
];

/// Optional feed packages (off by default; add via dashboard/CLI when desired).
pub const OPTIONAL_FEED_PACKAGES: &[&str] = &["com.google.android.youtube"];

#[derive(Debug, Default, Clone, Deserialize)]
pub struct DoomscrollQuery {
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub from_utc_ms: Option<i64>,
    #[serde(default)]
    pub to_utc_ms: Option<i64>,
    #[serde(default)]
    pub threshold_mins: Option<i64>,
    #[serde(default)]
    pub packages: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoomscrollConfig {
    pub packages: Vec<String>,
    pub threshold_mins: i64,
}

pub fn parse_packages_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw.split([',', '\n', ';']) {
        let pkg = entry.trim().to_ascii_lowercase();
        if pkg.is_empty() || out.iter().any(|existing| existing == &pkg) {
            continue;
        }
        out.push(pkg);
    }
    out
}

impl DoomscrollConfig {
    pub fn defaults() -> Self {
        Self {
            packages: DEFAULT_FEED_PACKAGES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            threshold_mins: DEFAULT_DOOMSCROLL_THRESHOLD_MINS,
        }
    }

    pub fn resolve_with_saved(saved: Option<Self>, query: &DoomscrollQuery) -> Self {
        let defaults = Self::defaults();
        let env_pkgs = std::env::var("DOOMSCROLL_PACKAGES").ok();
        let raw_pkgs = query
            .packages
            .as_deref()
            .filter(|s| !s.trim().is_empty());

        let packages = if let Some(q) = raw_pkgs {
            parse_packages_list(q)
        } else if let Some(s) = &saved {
            s.packages.clone()
        } else if let Some(env_list) = env_pkgs.as_deref().filter(|s| !s.trim().is_empty()) {
            parse_packages_list(env_list)
        } else {
            defaults.packages
        };

        let env_thresh = std::env::var("DOOMSCROLL_THRESHOLD_MINS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok());
        let threshold_mins = query
            .threshold_mins
            .or_else(|| saved.as_ref().map(|s| s.threshold_mins))
            .or(env_thresh)
            .unwrap_or(defaults.threshold_mins)
            .clamp(1, 720);

        Self {
            packages,
            threshold_mins,
        }
    }
}

pub async fn load_saved_config(pool: &SqlitePool) -> Result<Option<DoomscrollConfig>, sqlx::Error> {
    let row: Option<(String, i64)> = sqlx::query_as(
        "SELECT packages, threshold_mins FROM doomscroll_config WHERE id = 1;",
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|(pkgs, threshold_mins)| DoomscrollConfig {
        packages: parse_packages_list(&pkgs),
        threshold_mins: threshold_mins.clamp(1, 720),
    }))
}

pub async fn load_effective_config(pool: &SqlitePool) -> Result<DoomscrollConfig, sqlx::Error> {
    let saved = load_saved_config(pool).await?;
    Ok(DoomscrollConfig::resolve_with_saved(
        saved,
        &DoomscrollQuery::default(),
    ))
}

pub async fn save_config(
    pool: &SqlitePool,
    raw_packages: Option<&str>,
    threshold_mins: Option<i64>,
) -> Result<DoomscrollConfig, Box<dyn std::error::Error + Send + Sync>> {
    let current = load_effective_config(pool).await?;
    let next_packages = match raw_packages {
        Some(raw) => {
            let parsed = parse_packages_list(raw);
            if parsed.is_empty() {
                return Err("packages list must include at least one package name".into());
            }
            for p in &parsed {
                if p.contains('\\') || p.contains('/') || p.contains("://") || p.contains(' ') {
                    return Err(format!("invalid package identifier '{p}'").into());
                }
            }
            parsed
        }
        None => current.packages,
    };
    let next_thresh = threshold_mins.unwrap_or(current.threshold_mins).clamp(1, 720);
    let csv = next_packages.join(",");
    let now = devices::now_utc_ms();

    sqlx::query(
        "INSERT INTO doomscroll_config (id, packages, threshold_mins, updated_at_utc_ms)
         VALUES (1, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
            packages = excluded.packages,
            threshold_mins = excluded.threshold_mins,
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(&csv)
    .bind(next_thresh)
    .bind(now)
    .execute(pool)
    .await?;

    Ok(DoomscrollConfig {
        packages: next_packages,
        threshold_mins: next_thresh,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageBreakdown {
    pub package: String,
    pub duration_secs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoomscrollSession {
    pub device_id: String,
    pub device_name: String,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub tz_offset_secs: i32,
    pub active_duration_secs: i64,
    pub packages: Vec<PackageBreakdown>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DoomscrollResponse {
    pub threshold_mins: i64,
    pub packages: Vec<String>,
    pub count: usize,
    pub sessions: Vec<DoomscrollSession>,
}

#[derive(Debug, FromRow)]
struct ScreenSessionRow {
    device_id: String,
    device_name: String,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
    metadata: String,
}

pub async fn detect_doomscroll_sessions(
    pool: &SqlitePool,
    filter: &DoomscrollQuery,
) -> Result<(DoomscrollConfig, Vec<DoomscrollSession>), sqlx::Error> {
    let saved = load_saved_config(pool).await?;
    let cfg = DoomscrollConfig::resolve_with_saved(saved, filter);
    let threshold_ms = cfg.threshold_mins * 60_000;

    let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
        "SELECT COALESCE(e.device_id, '') AS device_id,
                COALESCE(d.name, e.device_id, 'phone') AS device_name,
                e.start_utc_ms, e.end_utc_ms, e.tz_offset_secs, e.metadata
         FROM events e
         LEFT JOIN devices d ON d.id = e.device_id
         WHERE e.kind = 'screen_session' AND e.end_utc_ms > e.start_utc_ms",
    );

    if let Some(dev) = filter.device.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        qb.push(" AND (e.device_id = ");
        qb.push_bind(dev.to_owned());
        qb.push(" OR d.name = ");
        qb.push_bind(dev.to_owned());
        qb.push(")");
    }
    if let Some(from) = filter.from_utc_ms {
        qb.push(" AND e.start_utc_ms >= ");
        qb.push_bind(from);
    }
    if let Some(to) = filter.to_utc_ms {
        qb.push(" AND e.end_utc_ms <= ");
        qb.push_bind(to);
    }
    qb.push(" ORDER BY COALESCE(e.device_id, '') ASC, e.start_utc_ms ASC, e.id ASC;");

    let rows = qb.build_query_as::<ScreenSessionRow>().fetch_all(pool).await?;

    struct OpenStretch {
        device_id: String,
        device_name: String,
        start_utc_ms: i64,
        end_utc_ms: i64,
        tz_offset_secs: i32,
        active_ms: i64,
        pkg_ms: BTreeMap<String, i64>,
    }

    let mut sessions = Vec::new();
    let mut current: Option<OpenStretch> = None;

    let finalize = |stretch: OpenStretch, out: &mut Vec<DoomscrollSession>| {
        if stretch.active_ms >= threshold_ms {
            let mut packages: Vec<PackageBreakdown> = stretch
                .pkg_ms
                .into_iter()
                .map(|(package, ms)| PackageBreakdown {
                    package,
                    duration_secs: ms / 1000,
                })
                .collect();
            packages.sort_by(|a, b| b.duration_secs.cmp(&a.duration_secs));
            out.push(DoomscrollSession {
                device_id: stretch.device_id,
                device_name: stretch.device_name,
                start_utc_ms: stretch.start_utc_ms,
                end_utc_ms: stretch.end_utc_ms,
                tz_offset_secs: stretch.tz_offset_secs,
                active_duration_secs: stretch.active_ms / 1000,
                packages,
            });
        }
    };

    for row in rows {
        let meta = serde_json::from_str::<Value>(&row.metadata).ok();
        let pkg = meta
            .as_ref()
            .and_then(|v| {
                v.get("package")
                    .and_then(Value::as_str)
                    .or_else(|| v.get("app").and_then(Value::as_str))
            })
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let category = meta
            .as_ref()
            .and_then(|v| v.get("category"))
            .and_then(Value::as_str);

        let is_feed = category == Some("feed")
            || (!pkg.is_empty() && cfg.packages.iter().any(|p| p == &pkg));

        if !is_feed {
            if let Some(open) = current.as_ref()
                && (row.device_id == open.device_id && row.end_utc_ms - row.start_utc_ms <= DOOMSCROLL_BRIDGE_GAP_MS)
            {
                // Quick non-feed check <= 60s won't break the streak unless total gap exceeds 60s.
                continue;
            }
            if let Some(open) = current.take() {
                finalize(open, &mut sessions);
            }
            continue;
        }

        let dur_ms = row.end_utc_ms.saturating_sub(row.start_utc_ms);
        match current {
            Some(ref mut open)
                if open.device_id == row.device_id
                    && row.start_utc_ms.saturating_sub(open.end_utc_ms) <= DOOMSCROLL_BRIDGE_GAP_MS =>
            {
                open.end_utc_ms = open.end_utc_ms.max(row.end_utc_ms);
                open.active_ms += dur_ms;
                *open.pkg_ms.entry(pkg).or_insert(0) += dur_ms;
            }
            Some(open) => {
                finalize(open, &mut sessions);
                let mut pkg_ms = BTreeMap::new();
                pkg_ms.insert(pkg, dur_ms);
                current = Some(OpenStretch {
                    device_id: row.device_id,
                    device_name: row.device_name,
                    start_utc_ms: row.start_utc_ms,
                    end_utc_ms: row.end_utc_ms,
                    tz_offset_secs: row.tz_offset_secs,
                    active_ms: dur_ms,
                    pkg_ms,
                });
            }
            None => {
                let mut pkg_ms = BTreeMap::new();
                pkg_ms.insert(pkg, dur_ms);
                current = Some(OpenStretch {
                    device_id: row.device_id,
                    device_name: row.device_name,
                    start_utc_ms: row.start_utc_ms,
                    end_utc_ms: row.end_utc_ms,
                    tz_offset_secs: row.tz_offset_secs,
                    active_ms: dur_ms,
                    pkg_ms,
                });
            }
        }
    }

    if let Some(open) = current.take() {
        finalize(open, &mut sessions);
    }

    sessions.sort_by(|a, b| b.start_utc_ms.cmp(&a.start_utc_ms));
    Ok((cfg, sessions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, devices};
    use telemetry_core::DeviceKind;

    async fn insert_screen(
        pool: &SqlitePool,
        raw_id: &str,
        ev_id: &str,
        dev_id: &str,
        seq: i64,
        start_ms: i64,
        end_ms: i64,
        pkg: &str,
    ) {
        sqlx::query(
            "INSERT INTO raw_events (id, device_id, epoch, seq, source, received_at_utc_ms, payload)
             VALUES (?, ?, 'ep-a33', ?, 'phone', ?, '{}');",
        )
        .bind(raw_id)
        .bind(dev_id)
        .bind(seq)
        .bind(end_ms)
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO events (id, raw_event_id, device_id, epoch, seq, source, kind, start_utc_ms, end_utc_ms, tz_offset_secs, metadata, created_at_utc_ms)
             VALUES (?, ?, ?, 'ep-a33', ?, 'phone', 'screen_session', ?, ?, 19800, ?, ?);",
        )
        .bind(ev_id)
        .bind(raw_id)
        .bind(dev_id)
        .bind(seq)
        .bind(start_ms)
        .bind(end_ms)
        .bind(format!("{{\"package\":\"{pkg}\"}}"))
        .bind(end_ms)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn detects_continuous_feed_stretches_above_20m_default_and_custom_thresholds() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_doomscroll_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&path).await.unwrap();
        let phone = devices::create_device(&pool, "galaxy-a33", DeviceKind::Phone)
            .await
            .unwrap();

        let t0 = 1_796_083_200_000i64;
        // 1. Long 25m YouTube check -> off by default so NOT flagged under defaults
        insert_screen(
            &pool,
            "r1",
            "e1",
            &phone.id,
            1,
            t0,
            t0 + 25 * 60_000,
            "com.google.android.youtube",
        )
        .await;

        // 2. Non-feed work app (Termux) for 30m
        let t_work = t0 + 30 * 60_000;
        insert_screen(
            &pool,
            "r2",
            "e2",
            &phone.id,
            2,
            t_work,
            t_work + 30 * 60_000,
            "com.termux",
        )
        .await;

        // 3. Long stretch: 12m Instagram + 10s switch + 11m Reddit = 23m total >= 20m threshold
        let t_doom = t0 + 70 * 60_000;
        insert_screen(
            &pool,
            "r3",
            "e3",
            &phone.id,
            3,
            t_doom,
            t_doom + 12 * 60_000,
            "com.instagram.android",
        )
        .await;
        insert_screen(
            &pool,
            "r4",
            "e4",
            &phone.id,
            4,
            t_doom + 12 * 60_000 + 10_000,
            t_doom + 23 * 60_000 + 10_000,
            "com.reddit.frontpage",
        )
        .await;

        let (cfg, sessions) = detect_doomscroll_sessions(&pool, &DoomscrollQuery::default())
            .await
            .unwrap();
        assert_eq!(cfg.threshold_mins, 20);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].active_duration_secs, 23 * 60);
        assert_eq!(sessions[0].packages.len(), 2);

        // Custom query overriding packages + threshold_mins picks up Termux if requested:
        let (_, custom) = detect_doomscroll_sessions(
            &pool,
            &DoomscrollQuery {
                packages: Some("com.termux".to_owned()),
                threshold_mins: Some(25),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].active_duration_secs, 30 * 60);

        // Saving config in SQLite updates detection immediately without env vars or restart:
        let saved = save_config(&pool, Some("com.termux"), Some(15))
            .await
            .unwrap();
        assert_eq!(saved.threshold_mins, 15);
        let (eff_cfg, eff_sessions) = detect_doomscroll_sessions(&pool, &DoomscrollQuery::default())
            .await
            .unwrap();
        assert_eq!(eff_cfg.threshold_mins, 15);
        assert_eq!(eff_cfg.packages, vec!["com.termux".to_owned()]);
        assert_eq!(eff_sessions.len(), 1);
        assert_eq!(eff_sessions[0].packages[0].package, "com.termux");

        pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
