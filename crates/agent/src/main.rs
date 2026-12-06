#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod platform;
mod queue;
mod sampler;
mod uploader;

use std::{
    fs::OpenOptions,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

use clap::Parser;
use reqwest::Client;
use telemetry_core::DEFAULT_IDLE_THRESHOLD_SECS;
use time::OffsetDateTime;
use tracing_subscriber::EnvFilter;

use crate::{
    platform::{MetricsCollector, sample_windows_activity},
    queue::LocalQueue,
    sampler::{ActivityTracker, SamplerConfig, TickInput},
};

#[derive(Parser)]
#[command(name = "telemetry-agent", about = "Personal Telemetry Hub laptop agent")]
struct Cli {
    /// Base URL of the Personal Telemetry Hub server (e.g. http://100.75.204.81:8080).
    #[arg(long, env = "TELEMETRY_SERVER_URL")]
    server_url: String,

    /// Device bearer token generated via `telemetry-server device add`.
    #[arg(long, env = "TELEMETRY_AGENT_TOKEN")]
    token: String,

    /// Path to the local SQLite store-and-forward buffer database.
    #[arg(long, env = "TELEMETRY_AGENT_DB", default_value = "agent-buffer.db")]
    db_path: PathBuf,

    /// Path to the agent log file (essential when running without a console window).
    #[arg(long, env = "TELEMETRY_AGENT_LOG", default_value = "telemetry-agent.log")]
    log_path: PathBuf,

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

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cli = Cli::parse();
    init_logging(&cli.log_path)?;

    let queue = LocalQueue::open(&cli.db_path).await?;
    tracing::info!(
        epoch = %queue.epoch(),
        db = %cli.db_path.display(),
        server_url = %cli.server_url,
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
    let start_ev = tracker.startup_event(now_ms, tz_secs);
    queue.enqueue_batch(&[start_ev], now_ms).await?;

    let client = Client::builder()
        .user_agent("personal-telemetry-agent/0.1")
        .timeout(Duration::from_secs(15))
        .build()?;

    let sample_dur = Duration::from_secs(cli.sample_secs.max(1));
    let mut last_mono = Instant::now();
    let mut backoff_until: Option<Instant> = None;
    let mut upload_failures: u32 = 0;

    loop {
        tokio::select! {
            _ = tokio::time::sleep(sample_dur) => {
                let now_mono = Instant::now();
                let mono_elapsed_ms = now_mono.duration_since(last_mono).as_millis() as i64;
                last_mono = now_mono;

                let (now_ms, tz_secs) = local_now();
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

                if !events.is_empty()
                    && let Err(e) = queue.enqueue_batch(&events, now_ms).await
                {
                    tracing::error!(error = %e, "failed to enqueue events to local buffer");
                }

                let can_upload = backoff_until.is_none_or(|until| now_mono >= until);
                if can_upload {
                    match uploader::flush_once(&client, &cli.server_url, &cli.token, &queue).await {
                        Ok(Some(ack)) => {
                            upload_failures = 0;
                            backoff_until = None;
                            tracing::debug!(
                                accepted = ack.accepted,
                                duplicates = ack.duplicates,
                                highest_confirmed = ?ack.highest_confirmed_seq,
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
                            let buffered = queue.pending_count().await.unwrap_or(-1);
                            tracing::warn!(
                                error = %err,
                                retry_in_secs = wait_secs,
                                buffered_events = buffered,
                                "upload failed; keeping events buffered locally"
                            );
                        }
                    }
                }
            }
            _ = shutdown_signal() => {
                tracing::info!("shutdown signal received; flushing open session and buffer");
                break;
            }
        }
    }

    let (now_ms, tz_secs) = local_now();
    let stop_events = tracker.flush_shutdown(now_ms, tz_secs);
    if let Err(e) = queue.enqueue_batch(&stop_events, now_ms).await {
        tracing::error!(error = %e, "failed to enqueue shutdown events");
    }
    if let Err(e) = uploader::flush_once(&client, &cli.server_url, &cli.token, &queue).await {
        tracing::warn!(error = %e, "final shutdown upload failed; events remain safely in buffer");
    }

    queue.close().await;
    Ok(())
}

fn init_logging(log_path: &PathBuf) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if let Some(parent) = log_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,telemetry_agent=debug")),
        )
        .with_ansi(false)
        .with_writer(Mutex::new(file))
        .init();

    Ok(())
}

fn local_now() -> (i64, i32) {
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let utc_ms = (now.unix_timestamp_nanos() / 1_000_000) as i64;
    let offset_secs = now.offset().whole_seconds();
    (utc_ms, offset_secs)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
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
        _ = terminate => {},
    }
}
