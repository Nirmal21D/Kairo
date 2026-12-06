#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod platform;
mod queue;
mod sampler;
mod uploader;

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use clap::Parser;
use reqwest::Client;
use telemetry_core::DEFAULT_IDLE_THRESHOLD_SECS;
use tracing_subscriber::EnvFilter;

use crate::{
    platform::{
        MetricsCollector, local_now, os_uptime_ms, sample_windows_activity, spawn_power_listener,
    },
    queue::LocalQueue,
    sampler::{ActivityTracker, PowerEvent, SamplerConfig, TickInput},
};

#[derive(Parser)]
#[command(name = "telemetry-agent", about = "Personal Telemetry Hub laptop agent")]
struct Cli {
    /// Base URL of the Personal Telemetry Hub server (e.g. http://100.75.204.81:8080).
    #[arg(long, env = "TELEMETRY_SERVER_URL")]
    server_url: Option<String>,

    /// Device bearer token (prefer TELEMETRY_AGENT_TOKEN or --token-file over --token).
    #[arg(long, env = "TELEMETRY_AGENT_TOKEN")]
    token: Option<String>,

    /// Path to a private file containing the bearer token (trimmed).
    #[arg(long, env = "TELEMETRY_AGENT_TOKEN_FILE")]
    token_file: Option<PathBuf>,

    /// Path to the local SQLite store-and-forward buffer database.
    /// Defaults to %LOCALAPPDATA%\PersonalTelemetryHub\agent-buffer.db on Windows.
    #[arg(long, env = "TELEMETRY_AGENT_DB")]
    db_path: Option<PathBuf>,

    /// Path to the agent log file.
    /// Defaults to %LOCALAPPDATA%\PersonalTelemetryHub\telemetry-agent.log on Windows.
    #[arg(long, env = "TELEMETRY_AGENT_LOG")]
    log_path: Option<PathBuf>,

    /// Optional stop-file path; creating this file triggers a graceful shutdown.
    #[arg(long, env = "TELEMETRY_AGENT_STOP_FILE")]
    stop_file: Option<PathBuf>,

    /// Attach or allocate a visible console window and mirror logs to stdout/stderr.
    #[arg(long, default_value_t = false)]
    console: bool,

    /// Print what events would be sent as JSON to stdout without uploading or touching the server.
    #[arg(long, default_value_t = false)]
    dry_run: bool,

    /// Optional limit on sampling ticks before exiting cleanly (useful with --dry-run).
    #[arg(long)]
    max_ticks: Option<u64>,

    /// Seconds between active-app/idle ticks.
    #[arg(long, env = "TELEMETRY_SAMPLE_SECS", default_value_t = 5)]
    sample_secs: u64,

    /// Seconds before merging/flushing an ongoing app_focus session chunk.
    #[arg(long, env = "TELEMETRY_FLUSH_SECS", default_value_t = 60)]
    flush_secs: u64,

    /// Seconds without keyboard/mouse input before closing the active session as idle.
    #[arg(long, env = "TELEMETRY_IDLE_SECS", default_value_t = DEFAULT_IDLE_THRESHOLD_SECS)]
    idle_secs: u64,

    /// Normal interval (seconds) between system_sample events (drops to sample_secs on slowdown).
    #[arg(long, env = "TELEMETRY_SYSTEM_SAMPLE_SECS", default_value_t = 15)]
    system_sample_secs: u64,
}

#[derive(Clone)]
struct LogSink {
    file: Arc<Mutex<File>>,
    mirror_console: bool,
}

impl Write for LogSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut f = self.file.lock().unwrap();
        f.write_all(buf)?;
        if self.mirror_console {
            let mut stderr = std::io::stderr();
            let _ = stderr.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.lock().unwrap().flush()?;
        if self.mirror_console {
            let _ = std::io::stderr().flush();
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogSink {
    type Writer = LogSink;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn default_agent_data_dir() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("PersonalTelemetryHub")
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".local/share/personal-telemetry-hub")
    } else {
        PathBuf::from(".")
    }
}

fn resolve_token(cli: &Cli) -> Result<String, String> {
    if let Some(tok) = cli
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(tok.to_owned());
    }
    if let Some(path) = &cli.token_file {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read token file '{}': {e}", path.display()))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("token file '{}' is empty", path.display()));
        }
        return Ok(trimmed.to_owned());
    }
    Err("missing device token: set TELEMETRY_AGENT_TOKEN or --token-file".to_owned())
}

#[cfg(windows)]
fn ensure_console_attached() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole};
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            let _ = AllocConsole();
        }
    }
}

#[cfg(not(windows))]
fn ensure_console_attached() {}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cli = Cli::parse();

    let mirror_console = cli.console || cli.dry_run || cfg!(debug_assertions);
    if cli.console || cli.dry_run {
        ensure_console_attached();
    }

    let data_dir = default_agent_data_dir();
    let db_path = cli
        .db_path
        .clone()
        .unwrap_or_else(|| data_dir.join("agent-buffer.db"));
    let log_path = cli
        .log_path
        .clone()
        .unwrap_or_else(|| data_dir.join("telemetry-agent.log"));
    let stop_file = cli.stop_file.clone().unwrap_or_else(|| {
        db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&data_dir)
            .join("agent.stop")
    });
    let _ = std::fs::remove_file(&stop_file);

    init_logging(&log_path, mirror_console)?;

    let (server_url, token) = if cli.dry_run {
        (String::new(), String::new())
    } else {
        let url = cli
            .server_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("missing server URL: set TELEMETRY_SERVER_URL or --server-url (or pass --dry-run)")?
            .to_owned();
        let tok = resolve_token(&cli)?;
        (url, tok)
    };

    let queue = if cli.dry_run {
        None
    } else {
        Some(LocalQueue::open(&db_path).await?)
    };

    tracing::info!(
        dry_run = cli.dry_run,
        epoch = queue.as_ref().map(|q| q.epoch()).unwrap_or("(dry-run)"),
        db = %db_path.display(),
        log = %log_path.display(),
        server_url = if cli.dry_run { "(dry-run)" } else { server_url.as_str() },
        idle_secs = cli.idle_secs,
        "telemetry-agent starting"
    );

    let sampler_cfg = SamplerConfig {
        flush_interval_ms: (cli.flush_secs.max(5) as i64) * 1000,
        idle_threshold_ms: cli.idle_secs.max(10) * 1000,
        system_sample_interval_ms: (cli.system_sample_secs.max(5) as i64) * 1000,
        ..SamplerConfig::default()
    };

    let mut tracker = ActivityTracker::new(sampler_cfg);
    let mut collector = MetricsCollector::new();

    let (now_ms, tz_secs) = local_now();
    let uptime_ms = os_uptime_ms();
    let prior = queue.as_ref().map(|q| q.prior_state());
    let start_events = tracker.startup_events(now_ms, tz_secs, uptime_ms, prior);
    if let Some(q) = &queue {
        q.enqueue_batch(&start_events, now_ms, uptime_ms).await?;
    } else {
        for (i, ev) in start_events.iter().enumerate() {
            println!(
                "[dry-run] {}",
                serde_json::to_string(&ev.into_ingest_event(i as i64 + 1))?
            );
        }
    }

    let client = Client::builder()
        .user_agent("personal-telemetry-agent/0.1")
        .timeout(Duration::from_secs(15))
        .build()?;

    let sample_dur = Duration::from_secs(cli.sample_secs.max(1));
    let (mut power_rx, _power_guard) = spawn_power_listener();
    let mut last_mono = Instant::now();
    let mut backoff_until: Option<Instant> = None;
    let mut upload_failures: u32 = 0;
    let mut dry_seq: i64 = start_events.len() as i64 + 1;
    let mut ticks: u64 = 0;
    let mut session_ended_via_os = false;

    loop {
        if cli.max_ticks.is_some_and(|max| ticks >= max) {
            break;
        }

        tokio::select! {
            Some(power_ev) = power_rx.recv() => {
                let (now_ms, _) = local_now();
                let up_ms = os_uptime_ms();
                let ack_opt = match &power_ev {
                    PowerEvent::SessionEnding { ack, .. } => ack.clone(),
                    _ => None,
                };
                let is_ending = matches!(power_ev, PowerEvent::SessionEnding { .. });
                let is_resume = matches!(power_ev, PowerEvent::Resume { .. });

                let events = tracker.on_power_event(power_ev);
                if !events.is_empty() {
                    if let Some(q) = &queue {
                        if let Err(e) = q.enqueue_batch(&events, now_ms, up_ms).await {
                            tracing::error!(error = %e, "failed to enqueue power event");
                        }
                        if is_ending {
                            let _ = q.mark_clean_exit(now_ms, up_ms).await;
                            // Best-effort quick flush capped at 1.0s so WM_ENDSESSION stays < 2s.
                            let _ = tokio::time::timeout(
                                Duration::from_millis(1000),
                                uploader::flush_once(&client, &server_url, &token, q),
                            ).await;
                        } else if is_resume {
                            let _ = uploader::flush_once(&client, &server_url, &token, q).await;
                        }
                    } else {
                        for ev in &events {
                            println!(
                                "[dry-run] {}",
                                serde_json::to_string(&ev.into_ingest_event(dry_seq))?
                            );
                            dry_seq += 1;
                        }
                    }
                }

                if let Some(ack) = ack_opt {
                    ack.notify_done();
                }
                if is_ending {
                    session_ended_via_os = true;
                    break;
                }
            }
            _ = tokio::time::sleep(sample_dur) => {
                ticks += 1;
                let now_mono = Instant::now();
                let mono_elapsed_ms = now_mono.duration_since(last_mono).as_millis() as i64;
                last_mono = now_mono;

                let (now_ms, tz_secs) = local_now();
                let up_ms = os_uptime_ms();
                let (active_app, idle_ms, is_locked) = sample_windows_activity();
                let metrics = collector.collect();

                let events = tracker.on_tick(TickInput {
                    now_wall_ms: now_ms,
                    tz_offset_secs: tz_secs,
                    mono_elapsed_ms,
                    active_app,
                    idle_ms,
                    is_locked,
                    metrics,
                });

                if let Some(q) = &queue {
                    if !events.is_empty()
                        && let Err(e) = q.enqueue_batch(&events, now_ms, up_ms).await
                    {
                        tracing::error!(error = %e, "failed to enqueue events to local buffer");
                    }

                    let can_upload = backoff_until.is_none_or(|until| now_mono >= until);
                    if can_upload {
                        match uploader::flush_once(&client, &server_url, &token, q).await {
                            Ok(Some(outcome)) => {
                                upload_failures = 0;
                                backoff_until = None;
                                tracing::info!(
                                    accepted = outcome.accepted,
                                    duplicates = outcome.duplicates,
                                    quarantined = outcome.quarantined,
                                    highest_confirmed = ?outcome.highest_confirmed_seq,
                                    "uploaded telemetry batch"
                                );
                            }
                            Ok(None) => {
                                upload_failures = 0;
                                backoff_until = None;
                            }
                            Err(err) => {
                                upload_failures = upload_failures.saturating_add(1);
                                let wait_secs = (5u64 << upload_failures.min(6)).min(300);
                                backoff_until = Some(now_mono + Duration::from_secs(wait_secs));
                                let buffered = q.pending_count().await.unwrap_or(-1);
                                tracing::warn!(
                                    error = %err,
                                    retry_in_secs = wait_secs,
                                    buffered_events = buffered,
                                    "upload failed; keeping events buffered locally"
                                );
                            }
                        }
                    }
                } else {
                    for ev in &events {
                        println!(
                            "[dry-run] {}",
                            serde_json::to_string(&ev.into_ingest_event(dry_seq))?
                        );
                        dry_seq += 1;
                    }
                }
            }
            _ = shutdown_signal(&stop_file) => {
                tracing::info!("shutdown signal received; flushing open session and buffer");
                break;
            }
        }
    }

    if !session_ended_via_os {
        let (now_ms, tz_secs) = local_now();
        let up_ms = os_uptime_ms();
        let stop_events = tracker.flush_shutdown(now_ms, tz_secs);
        if let Some(q) = queue {
            if let Err(e) = q.enqueue_batch(&stop_events, now_ms, up_ms).await {
                tracing::error!(error = %e, "failed to enqueue shutdown events");
            }
            let _ = q.mark_clean_exit(now_ms, up_ms).await;
            if let Err(e) = uploader::flush_once(&client, &server_url, &token, &q).await {
                tracing::warn!(error = %e, "final shutdown upload failed; events remain safely in buffer");
            } else {
                tracing::info!("agent_stop flushed cleanly");
            }
            q.close().await;
        } else {
            for ev in &stop_events {
                println!(
                    "[dry-run] {}",
                    serde_json::to_string(&ev.into_ingest_event(dry_seq))?
                );
                dry_seq += 1;
            }
        }
    } else if let Some(q) = queue {
        q.close().await;
    }

    Ok(())
}

fn init_logging(
    log_path: &PathBuf,
    mirror_console: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if let Some(parent) = log_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;

    let sink = LogSink {
        file: Arc::new(Mutex::new(file)),
        mirror_console,
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,telemetry_agent=debug")),
        )
        .with_ansi(false)
        .with_writer(sink)
        .init();

    Ok(())
}

async fn shutdown_signal(stop_file: &std::path::Path) {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    let stop_file_wait = async {
        loop {
            if stop_file.exists() {
                let _ = std::fs::remove_file(stop_file);
                tracing::info!(path = %stop_file.display(), "stop file detected");
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = stop_file_wait => {},
        _ = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_file_triggers_graceful_shutdown_and_cleans_up_marker() {
        let stop_path = std::env::temp_dir().join(format!(
            "telemetry_agent_stop_{}.stop",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let trigger_path = stop_path.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            std::fs::write(&trigger_path, b"stop").unwrap();
        });

        tokio::time::timeout(Duration::from_secs(2), shutdown_signal(&stop_path))
            .await
            .expect("shutdown_signal should complete promptly on stop file");
        assert!(!stop_path.exists());
    }
}
