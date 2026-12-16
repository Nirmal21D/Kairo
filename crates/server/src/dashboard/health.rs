use maud::{Markup, html};

use super::{format_duration, format_local_time, format_relative_age, timeline};
use crate::{
    devices,
    queries::{ConnectorView, CoverageView, DayInsights, DeviceView, HubRichOverview},
    sleep::IdleSuspectedBlock,
};
#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct BackupMarker {
    timestamp_utc_ms: i64,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    verified: bool,
    #[serde(default)]
    secondary_configured: bool,
    #[serde(default)]
    secondary_ok: bool,
}

fn backup_marker_path() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("TELEMETRY_BACKUP_MARKER") {
        if !p.is_empty() {
            return Some(std::path::PathBuf::from(p));
        }
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return Some(
            std::path::PathBuf::from(local)
                .join("PersonalTelemetryHub")
                .join("last-backup-ok.json"),
        );
    }
    None
}

pub(super) fn parse_backup_marker_str(raw: &str) -> Option<BackupMarker> {
    serde_json::from_str::<BackupMarker>(raw.trim()).ok()
}

fn load_backup_marker() -> Option<BackupMarker> {
    let path = backup_marker_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    parse_backup_marker_str(&raw)
}

pub(super) fn render_backup_status(marker: Option<&BackupMarker>, now_ms: i64) -> Markup {
    const STALE_AFTER_MS: i64 = 36 * 3_600_000;
    html! {
        div class="doom-session" {
            div style="display:flex;justify-content:space-between;align-items:center;gap:0.4rem;flex-wrap:wrap;" {
                strong { "Last backup" }
                div style="display:flex;gap:0.35rem;flex-wrap:wrap;" {
                    @if let Some(m) = marker {
                        @let fresh = now_ms.saturating_sub(m.timestamp_utc_ms) <= STALE_AFTER_MS;
                        span class=(if fresh { "pill pill-accent" } else { "pill pill-amber" }) {
                            (format_relative_age(now_ms, m.timestamp_utc_ms))
                        }
                        @if m.secondary_ok {
                            span class="pill pill-accent" { "Off-drive OK" }
                        } @else if m.secondary_configured {
                            span class="pill pill-coral" { "Off-drive failed" }
                        } @else {
                            span class="pill pill-amber" { "Local C: only" }
                        }
                    } @else {
                        span class="pill pill-amber" { "no marker" }
                    }
                }
            }
            @if let Some(m) = marker {
                div class="cov-meta" {
                    "mode " (m.mode.as_deref().unwrap_or("daily"))
                    @if m.verified { " · verified" }
                }
            } @else {
                div class="cov-meta" { "Run backup-windows.ps1 to record last-backup-ok.json" }
            }
        }
    }
}

pub(super) fn render_health_tab(
    insights: &DayInsights,
    coverage: &[CoverageView],
    rich: &HubRichOverview,
    connectors: &[ConnectorView],
    devices: &[DeviceView],
) -> Markup {
    let now_ms = devices::now_utc_ms();
    html! {
        div class="two-col" {
            (render_coverage_summary(coverage))

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Laptop Telemetry & Overhead" }
                    div style="display:flex;gap:0.35rem;flex-wrap:wrap;" {
                        @if insights.laptop_docked == Some(true) {
                            span class="pill pill-accent" { "Docked" }
                        }
                        @if let Some((gpct, gtemp)) = insights.gpu_latest {
                            span class="pill pill-neutral" {
                                (format!("GPU {gpct:.0}%"))
                                @if let Some(gt) = gtemp { (format!(" · {gt:.0}°C")) }
                            }
                        }
                        @if let Some(t) = insights.temp_latest_c {
                            span class="pill pill-sky" { (format!("{t:.0}°C")) }
                        }
                    }
                }
                div id="uplot-sys-chart"
                    style="width:100%;min-height:132px;"
                    data-cpu=(serde_json::to_string(&insights.cpu_sparkline).unwrap_or_else(|_| "[]".to_owned()))
                    data-gpu=(serde_json::to_string(&insights.gpu_sparkline).unwrap_or_else(|_| "[]".to_owned())) {}
                div class="swim-legend" style="margin-top:0.35rem;" {
                    span class="leg-item" { span class="legend-dot" style="background:#2563eb" {} "CPU %" }
                    @if !insights.gpu_sparkline.is_empty() {
                        span class="leg-item" { span class="legend-dot" style="background:#111111" {} "GPU %" }
                    }
                }
                div class="cov-meta" style="margin-top:0.55rem;" {
                    @if let Some((used, tot)) = insights.ram_latest_mb {
                        "RAM " (format!("{:.1}/{:.1} GB", used / 1024.0, tot / 1024.0))
                    }
                    @if let Some(df) = rich.laptop_disk_free_pct {
                        " · Disk free " (format!("{df:.0}%"))
                    }
                    @if let (Some(rx), Some(tx)) = (rich.laptop_net_rx_kb_s, rich.laptop_net_tx_kb_s) {
                        " · " (timeline::format_net_rate(rx, tx))
                    }
                }
                div class="cov-meta" {
                    @if let (Some(ac), Some(ar)) = (insights.agent_cpu_latest_pct, insights.agent_ram_latest_mb) {
                        "Agent overhead: CPU " (format!("{ac:.2}%")) " · RAM " (format!("{ar:.1} MB"))
                    } @else {
                        "Agent telemetry active"
                    }
                }
                @if !insights.top_processes.is_empty() {
                    div style="margin-top:0.65rem;" {
                        div class="kpi-top" style="margin-bottom:0.35rem;" { "Latest top processes" }
                        @for (name, cpu, ram) in &insights.top_processes {
                            div class="legend-row" {
                                span class="legend-left" { (name) }
                                span class="legend-right" { (format!("{cpu:.1}% CPU · {ram:.0} MB")) }
                            }
                        }
                    }
                }
            }
        }

        div class="two-col" {
            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Sync & Device Status" }
                    span class="pill" { (devices.len()) " registered" }
                }
                @for d in devices {
                    @let fresh = d.last_seen_utc_ms.is_some_and(|t| now_ms - t < 30 * 60_000);
                    div class="doom-session" {
                        div style="display:flex;justify-content:space-between;align-items:center;" {
                            strong { (d.name) " (" (d.kind) ")" }
                            span class=(if !d.revoked && fresh { "pill pill-accent" } else { "pill pill-amber" }) {
                                @if d.revoked { "revoked" } @else if let Some(seen) = d.last_seen_utc_ms { (format_relative_age(now_ms, seen)) } @else { "never seen" }
                            }
                        }
                        div class="cov-meta" { "prefix " (d.token_prefix) " · seq " (d.last_seq) }
                    }
                }
                (render_backup_status(load_backup_marker().as_ref(), now_ms))
            }

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Pull Connectors" }
                    span class="pill pill-neutral" { (connectors.len()) " active" }
                }
                @if connectors.is_empty() {
                    div class="muted-note" { "No external pull connectors active." }
                } @else {
                    @for c in connectors {
                        div class="doom-session" {
                            div style="display:flex;justify-content:space-between;" {
                                strong { (c.connector) }
                                @if let Some(err) = &c.last_error {
                                    span class="pill pill-coral" { (err) }
                                } @else if c.backfill_done {
                                    span class="pill pill-accent" { "Synced" }
                                } @else {
                                    span class="pill pill-sky" { "Backfilling" }
                                }
                            }
                            @if let Some(ok) = c.last_success_utc_ms {
                                div class="cov-meta" { "Last success " (format_relative_age(now_ms, ok)) }
                            }
                        }
                    }
                }
            }
        }

        @if !insights.slowdown_culprits.is_empty() {
            section class="card" style="margin-top:1rem;" {
                div class="section-head" {
                    span class="section-title" { "Slowdown Culprits" }
                    span class="pill pill-amber" { (insights.slowdown_culprits.len()) " spikes" }
                }
                @for c in &insights.slowdown_culprits {
                    div class="doom-session" {
                        div style="display:flex;justify-content:space-between;align-items:center;" {
                            strong { (format_local_time(c.utc_ms, insights.tz_offset_secs)) " · " (c.reason.to_uppercase()) }
                            span class="pill pill-amber" {
                                (format!("CPU {:.0}%", c.cpu_pct))
                                @if let Some(gp) = c.gpu_pct { (format!(" · GPU {gp:.0}%")) }
                            }
                        }
                        @if let Some(proc_name) = &c.top_proc {
                            div class="cov-meta" { "Top process: " (proc_name) }
                        }
                    }
                }
            }
        }

        @let resolved_idle: Vec<&IdleSuspectedBlock> = insights
            .sleep_summary
            .idle_suspected
            .iter()
            .filter(|b| b.status != "pending")
            .collect();
        @if !resolved_idle.is_empty() {
            (render_idle_suspected_card(&resolved_idle, &insights.day, "health", "Idle-Screen Sleep Overrides", false))
        }
    }
}

pub(super) fn render_idle_suspected_card(
    blocks: &[&IdleSuspectedBlock],
    day: &str,
    tab: &str,
    title: &str,
    highlight_amber: bool,
) -> Markup {
    let border_style = if highlight_amber {
        "margin-bottom:1.1rem;border-color:rgba(246,173,85,0.35);"
    } else {
        "margin-top:0.2rem;"
    };
    html! {
        section class="card" style=(border_style) {
            div class="section-head" {
                span class="section-title" { (title) }
                span class=(if highlight_amber { "pill pill-amber" } else { "pill" }) {
                    (blocks.len()) (if highlight_amber { " flagged" } else { " saved" })
                }
            }
            div class="app-bars" {
                @for blk in blocks {
                    div class="doom-session" style="display:flex;justify-content:space-between;align-items:center;gap:0.8rem;flex-wrap:wrap;" {
                        div {
                            strong { "Were you asleep? · " (blk.app) }
                            " · "
                            (format_local_time(blk.app_start_utc_ms, blk.tz_offset_secs))
                            " → "
                            (format_local_time(blk.end_utc_ms, blk.tz_offset_secs))
                            " (est. sleep from "
                            (format_local_time(blk.start_utc_ms, blk.tz_offset_secs))
                            ")"
                            @if blk.status != "pending" {
                                " "
                                span class=(if blk.status == "confirmed" { "pill pill-accent" } else { "pill" }) {
                                    (blk.status)
                                }
                            }
                        }
                        div style="display:flex;gap:0.45rem;align-items:center;" {
                            @if blk.status != "confirmed" {
                                form method="post" action="/sleep/override" style="margin:0;" {
                                    input type="hidden" name="block_key" value=(blk.block_key);
                                    input type="hidden" name="decision" value="confirmed";
                                    input type="hidden" name="day" value=(day);
                                    input type="hidden" name="tab" value=(tab);
                                    button type="submit" style="background:var(--accent-soft);color:var(--accent);border:1px solid rgba(37,99,235,0.35);" {
                                        "Yes, asleep"
                                    }
                                }
                            }
                            @if blk.status != "rejected" {
                                form method="post" action="/sleep/override" style="margin:0;" {
                                    input type="hidden" name="block_key" value=(blk.block_key);
                                    input type="hidden" name="decision" value="rejected";
                                    input type="hidden" name="day" value=(day);
                                    input type="hidden" name="tab" value=(tab);
                                    button type="submit" style="background:var(--surface-2);color:var(--text-dim);border:1px solid var(--border);" {
                                        "No, awake"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_coverage_summary(coverage: &[CoverageView]) -> Markup {
    html! {
        section class="card" {
            div class="section-head" {
                span class="section-title" { "Device Coverage" }
                span class="pill" { "Derived from events" }
            }
            @if coverage.is_empty() {
                div class="muted-note" { "No coverage rows computed yet." }
            } @else {
                div class="cov-list" {
                    @for row in coverage.iter().take(6) {
                        @let total = (row.observed_secs + row.asleep_secs + row.paused_secs + row.agent_stopped_secs + row.missing_secs).max(1) as f64;
                        @let p_obs = (row.observed_secs as f64 / total) * 100.0;
                        @let p_asl = (row.asleep_secs as f64 / total) * 100.0;
                        @let p_pau = (row.paused_secs as f64 / total) * 100.0;
                        @let p_stp = (row.agent_stopped_secs as f64 / total) * 100.0;
                        @let p_mis = (row.missing_secs as f64 / total) * 100.0;
                        @let asleep_label = if row.device_kind == "phone" { "standby " } else { "asleep " };
                        div class="cov-row" {
                            div class="cov-row-head" {
                                span {
                                    strong { (row.device_name) }
                                    " · " (row.day)
                                }
                                span style="color:var(--text-muted);" { (row.event_count) " events" }
                            }
                            div class="cov-bar" role="img" aria-label="Coverage breakdown bar" {
                                @if row.observed_secs > 0 {
                                    div class="seg-obs" style=(format!("width:{p_obs:.2}%")) title=(format!("Observed {}", format_duration(row.observed_secs * 1000))) {}
                                }
                                @if row.asleep_secs > 0 {
                                    div class="seg-asleep" style=(format!("width:{p_asl:.2}%")) title=(format!("{} {}", if row.device_kind == "phone" { "Standby" } else { "Asleep/Off" }, format_duration(row.asleep_secs * 1000))) {}
                                }
                                @if row.paused_secs > 0 {
                                    div class="seg-paused" style=(format!("width:{p_pau:.2}%")) title=(format!("Paused {}", format_duration(row.paused_secs * 1000))) {}
                                }
                                @if row.agent_stopped_secs > 0 {
                                    div class="seg-stopped" style=(format!("width:{p_stp:.2}%")) title=(format!("Stopped {}", format_duration(row.agent_stopped_secs * 1000))) {}
                                }
                                @if row.missing_secs > 0 {
                                    div class="seg-missing" style=(format!("width:{p_mis:.2}%")) title=(format!("Missing {}", format_duration(row.missing_secs * 1000))) {}
                                }
                            }
                            div class="cov-meta" {
                                "observed " (format_duration(row.observed_secs * 1000))
                                " · " (asleep_label) (format_duration(row.asleep_secs * 1000))
                                @if row.paused_secs > 0 { " · paused " (format_duration(row.paused_secs * 1000)) }
                                @if row.agent_stopped_secs > 0 { " · stopped " (format_duration(row.agent_stopped_secs * 1000)) }
                                @if row.missing_secs > 0 {
                                    " · " span style="color:var(--coral)" { "missing " (format_duration(row.missing_secs * 1000)) }
                                } @else {
                                    " · missing 0s"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
