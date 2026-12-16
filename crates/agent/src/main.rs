#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod platform;
mod queue;
mod sampler;
mod uploader;

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use clap::{Parser, Subcommand, ValueEnum};
use reqwest::Client;
use telemetry_core::{DEFAULT_IDLE_THRESHOLD_SECS, logging::RotatingFile};
use tracing_subscriber::EnvFilter;

use crate::{
    platform::{
        MetricsCollector, local_now, os_uptime_ms, sample_windows_activity, spawn_power_listener,
    },
    queue::LocalQueue,
    sampler::{ActivityTracker, IgnoreMode, PendingEvent, PowerEvent, SamplerConfig, TickInput},
};

#[derive(Parser)]
#[command(name = "telemetry-agent", about = "Kairo laptop agent")]
struct Cli {
    #[command(subcommand)]
    command: Option<AgentCommand>,

    /// Base URL of the Kairo server (e.g. http://100.64.0.1:8080).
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

    /// Optional pause-file path; while this file exists, all collection stops (`agent_stop:paused`).
    #[arg(long, env = "TELEMETRY_AGENT_PAUSE_FILE")]
    pause_file: Option<PathBuf>,

    /// Comma-separated executable names to redact/omit (e.g. KeePassXC.exe,Bitwarden.exe).
    #[arg(long, env = "TELEMETRY_IGNORE_APPS", value_delimiter = ',')]
    ignore_apps: Vec<String>,

    /// Optional newline-separated ignore-list file (defaults to %LOCALAPPDATA%\PersonalTelemetryHub\ignore-apps.txt).
    #[arg(long, env = "TELEMETRY_IGNORE_APPS_FILE")]
    ignore_apps_file: Option<PathBuf>,

    /// How ignored executables are recorded (`private` replaces with "(private)", `omit` skips them completely).
    #[arg(long, env = "TELEMETRY_IGNORE_MODE", value_enum, default_value_t = CliIgnoreMode::Private)]
    ignore_mode: CliIgnoreMode,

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

    /// Opt-in: prevent idle timeouts while audio playback is active (bounded by --max-audio-idle-secs).
    #[arg(long, env = "TELEMETRY_SUPPRESS_IDLE_ON_AUDIO", default_value_t = false)]
    suppress_idle_on_audio: bool,

    /// Maximum seconds without keyboard/mouse input during which audio playback can suppress idle when opted in.
    #[arg(long, env = "TELEMETRY_MAX_AUDIO_IDLE_SECS", default_value_t = 1800)]
    max_audio_idle_secs: u64,

    /// Localhost bind address for optional MV3 browser-domain-hint POSTs (set to "off" to disable).
    #[arg(long, env = "TELEMETRY_BROWSER_HINT_ADDR", default_value = "127.0.0.1:47821")]
    browser_hint_addr: String,
}

#[derive(Subcommand)]
enum AgentCommand {
    /// Pair this laptop with a Kairo server using a single-use pairing code.
    Pair {
        /// Base URL of the Kairo server (e.g. http://100.64.0.1:8080).
        #[arg(long)]
        server_url: String,
        /// Single-use pairing code (e.g. KAIRO-XXXX-XXXX).
        #[arg(long)]
        code: String,
        /// Optional device name override.
        #[arg(long)]
        device_name: Option<String>,
        /// Where to save the issued bearer token (defaults to %LOCALAPPDATA%\PersonalTelemetryHub\agent-token.txt).
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Optional agent.env file to update with TELEMETRY_SERVER_URL and TELEMETRY_AGENT_TOKEN_FILE.
        #[arg(long)]
        env_file: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum CliIgnoreMode {
    Private,
    Omit,
}

impl From<CliIgnoreMode> for IgnoreMode {
    fn from(value: CliIgnoreMode) -> Self {
        match value {
            CliIgnoreMode::Private => Self::Private,
            CliIgnoreMode::Omit => Self::Omit,
        }
    }
}

#[derive(Clone)]
struct LogSink {
    file: Arc<Mutex<RotatingFile>>,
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

#[derive(serde::Deserialize)]
struct PairClaimResponse {
    device_id: String,
    device_name: String,
    bearer_token: String,
    token_prefix: String,
}

fn upsert_env_file(path: &Path, server_url: &str, token_file: &Path) -> std::io::Result<()> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut saw_url = false;
    let mut saw_tok = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("TELEMETRY_SERVER_URL=") {
            lines.push(format!("TELEMETRY_SERVER_URL={server_url}"));
            saw_url = true;
        } else if trimmed.starts_with("TELEMETRY_AGENT_TOKEN_FILE=") {
            lines.push(format!("TELEMETRY_AGENT_TOKEN_FILE={}", token_file.display()));
            saw_tok = true;
        } else {
            lines.push(line.to_owned());
        }
    }
    if !saw_url {
        lines.push(format!("TELEMETRY_SERVER_URL={server_url}"));
    }
    if !saw_tok {
        lines.push(format!("TELEMETRY_AGENT_TOKEN_FILE={}", token_file.display()));
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{}\n", lines.join("\n")))
}

async fn run_pair_command(
    server_url: String,
    code: String,
    device_name: Option<String>,
    token_file: Option<PathBuf>,
    env_file: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let base = server_url.trim().trim_end_matches('/').to_owned();
    let claim_url = format!("{base}/v1/pair/claim");
    let client = Client::builder().timeout(Duration::from_secs(15)).build()?;
    let payload = serde_json::json!({
        "code": code.trim(),
        "device_name": device_name,
    });
    let resp = client.post(&claim_url).json(&payload).send().await?;
    let status = resp.status();
    let body = resp.text().await?;
    if !status.is_success() {
        return Err(format!("pairing failed ({status}): {body}").into());
    }
    let claimed: PairClaimResponse = serde_json::from_str(&body)?;

    let data_dir = default_agent_data_dir();
    let token_path = token_file.unwrap_or_else(|| data_dir.join("agent-token.txt"));
    if let Some(parent) = token_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&token_path, format!("{}\n", claimed.bearer_token))?;

    let env_path = env_file.unwrap_or_else(|| data_dir.join("agent.env"));
    upsert_env_file(&env_path, &base, &token_path)?;

    println!(
        "Paired device '{}' ({}, token {}...).",
        claimed.device_name, claimed.device_id, claimed.token_prefix
    );
    println!("Token saved to {}", token_path.display());
    println!("Agent config updated at {}", env_path.display());
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cli = Cli::parse();
    if let Some(AgentCommand::Pair {
        server_url,
        code,
        device_name,
        token_file,
        env_file,
    }) = cli.command
    {
        ensure_console_attached();
        return run_pair_command(server_url, code, device_name, token_file, env_file).await;
    }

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
    let pause_file = cli.pause_file.clone().unwrap_or_else(|| {
        db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&data_dir)
            .join("agent.pause")
    });
    let ignore_apps_file = cli.ignore_apps_file.clone().unwrap_or_else(|| {
        db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&data_dir)
            .join("ignore-apps.txt")
    });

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

    let ignore_mode: IgnoreMode = cli.ignore_mode.into();
    let mut ignore_watcher = IgnoreAppsWatcher::new(cli.ignore_apps.clone(), ignore_apps_file.clone());
    let initial_ignored = ignore_watcher.reload_if_changed().unwrap_or_default();

    tracing::info!(
        dry_run = cli.dry_run,
        epoch = queue.as_ref().map(|q| q.epoch()).unwrap_or("(dry-run)"),
        db = %db_path.display(),
        log = %log_path.display(),
        server_url = if cli.dry_run { "(dry-run)" } else { server_url.as_str() },
        idle_secs = cli.idle_secs,
        ignore_count = initial_ignored.len(),
        ignore_mode = ?ignore_mode,
        pause_file = %pause_file.display(),
        "telemetry-agent starting"
    );

    let sampler_cfg = SamplerConfig {
        flush_interval_ms: (cli.flush_secs.max(5) as i64) * 1000,
        idle_threshold_ms: cli.idle_secs.max(10) * 1000,
        system_sample_interval_ms: (cli.system_sample_secs.max(5) as i64) * 1000,
        ignored_apps: initial_ignored,
        ignore_mode,
        suppress_idle_on_audio: cli.suppress_idle_on_audio,
        max_audio_idle_ms: cli.max_audio_idle_secs.max(60) * 1000,
        ..SamplerConfig::default()
    };

    let mut tracker = ActivityTracker::new(sampler_cfg);
    let mut collector = MetricsCollector::new();
    let browser_hint = Arc::new(BrowserHintState::default());
    if !cli.dry_run && !cli.browser_hint_addr.eq_ignore_ascii_case("off") {
        spawn_browser_hint_listener(cli.browser_hint_addr.clone(), Arc::clone(&browser_hint));
    }

    let (now_ms, tz_secs) = local_now();
    let uptime_ms = os_uptime_ms();
    let prior = queue.as_ref().map(|q| q.prior_state());
    let mut start_events = tracker.startup_events(now_ms, tz_secs, uptime_ms, prior);
    let mut is_paused = pause_file.exists();
    if is_paused {
        tracing::info!(path = %pause_file.display(), "pause file present at startup; collection paused");
        start_events.extend(tracker.flush_pause(now_ms, tz_secs));
    }
    let mut dry_seq: i64 = 1;
    if let Some(q) = &queue {
        q.enqueue_batch(&start_events, now_ms, uptime_ms).await?;
    } else {
        print_dry_run_events(&start_events, &mut dry_seq)?;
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

                let events = if is_paused && !is_ending {
                    Vec::new()
                } else {
                    tracker.on_power_event(power_ev)
                };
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
                        print_dry_run_events(&events, &mut dry_seq)?;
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

                if let Some(updated_ignored) = ignore_watcher.reload_if_changed() {
                    tracing::info!(
                        count = updated_ignored.len(),
                        file = %ignore_apps_file.display(),
                        "updated ignore-apps list"
                    );
                    tracker.set_ignored_apps(updated_ignored, ignore_mode);
                }

                let (now_ms, tz_secs) = local_now();
                let up_ms = os_uptime_ms();
                let pause_exists = pause_file.exists();

                let events = if pause_exists {
                    if !is_paused {
                        is_paused = true;
                        tracing::info!(path = %pause_file.display(), "pause file detected; stopping collection");
                        tracker.flush_pause(now_ms, tz_secs)
                    } else {
                        Vec::new()
                    }
                } else {
                    let mut batch = Vec::new();
                    if is_paused {
                        is_paused = false;
                        tracing::info!(path = %pause_file.display(), "pause file removed; resuming collection");
                        batch.push(tracker.resume_from_pause(now_ms, tz_secs));
                    }
                    let (active_app, idle_ms, is_locked) = sample_windows_activity();
                    let metrics = collector.collect();
                    let domain_hint = browser_hint.current_if_fresh(now_ms, 15_000);
                    batch.extend(tracker.on_tick_with_domain(
                        TickInput {
                            now_wall_ms: now_ms,
                            tz_offset_secs: tz_secs,
                            mono_elapsed_ms,
                            active_app,
                            idle_ms,
                            is_locked,
                            metrics,
                        },
                        domain_hint.as_deref(),
                    ));
                    batch
                };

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
                    print_dry_run_events(&events, &mut dry_seq)?;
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
        let stop_events = if is_paused {
            Vec::new()
        } else {
            tracker.flush_shutdown(now_ms, tz_secs)
        };
        if let Some(q) = queue {
            if !stop_events.is_empty()
                && let Err(e) = q.enqueue_batch(&stop_events, now_ms, up_ms).await
            {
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
            print_dry_run_events(&stop_events, &mut dry_seq)?;
        }
    } else if let Some(q) = queue {
        q.close().await;
    }

    Ok(())
}

fn print_dry_run_events(
    events: &[PendingEvent],
    dry_seq: &mut i64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for ev in events {
        println!(
            "[dry-run] {}",
            serde_json::to_string(&ev.into_ingest_event(*dry_seq))?
        );
        *dry_seq += 1;
    }
    Ok(())
}

struct IgnoreAppsWatcher {
    cli_apps: Vec<String>,
    file_path: PathBuf,
    initialized: bool,
    last_exists: bool,
    last_mtime: Option<SystemTime>,
}

impl IgnoreAppsWatcher {
    fn new(cli_apps: Vec<String>, file_path: PathBuf) -> Self {
        Self {
            cli_apps,
            file_path,
            initialized: false,
            last_exists: false,
            last_mtime: None,
        }
    }

    fn reload_if_changed(&mut self) -> Option<Vec<String>> {
        let meta = std::fs::metadata(&self.file_path).ok();
        let exists = meta.is_some();
        let mtime = meta.and_then(|m| m.modified().ok());
        if self.initialized && exists == self.last_exists && mtime == self.last_mtime {
            return None;
        }
        self.initialized = true;
        self.last_exists = exists;
        self.last_mtime = mtime;

        let mut merged = Vec::new();
        for entry in &self.cli_apps {
            push_unique_exe(&mut merged, entry);
        }
        if exists && let Ok(raw) = std::fs::read_to_string(&self.file_path) {
            for entry in parse_ignore_file_contents(&raw) {
                push_unique_exe(&mut merged, &entry);
            }
        }
        Some(merged)
    }
}

#[derive(Default)]
struct BrowserHintState {
    latest: Mutex<Option<(String, i64)>>,
}

impl BrowserHintState {
    fn update(&self, domain_or_clear: Option<String>, now_ms: i64) {
        let mut guard = self.latest.lock().unwrap();
        *guard = domain_or_clear.map(|d| (d, now_ms));
    }

    fn current_if_fresh(&self, now_ms: i64, max_age_ms: i64) -> Option<String> {
        let guard = self.latest.lock().unwrap();
        let (ref domain, ts) = *guard.as_ref()?;
        if now_ms.saturating_sub(ts) <= max_age_ms {
            Some(domain.clone())
        } else {
            None
        }
    }
}

#[derive(serde::Deserialize)]
struct BrowserHintPayload {
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    incognito: bool,
}

fn sanitize_browser_domain(raw: &str) -> Result<String, &'static str> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() || clean.len() > 253 {
        return Err("domain must be 1..=253 chars");
    }
    if clean.contains('/')
        || clean.contains('\\')
        || clean.contains('?')
        || clean.contains('=')
        || clean.contains(':')
        || clean.chars().any(char::is_whitespace)
    {
        return Err("domain must be hostname-only without scheme, path, query, or whitespace");
    }
    Ok(clean)
}

fn parse_browser_hint_json(body: &str) -> Result<Option<String>, &'static str> {
    let payload: BrowserHintPayload =
        serde_json::from_str(body).map_err(|_| "invalid browser hint json")?;
    if payload.incognito {
        return Ok(None);
    }
    match payload.domain {
        Some(raw) => sanitize_browser_domain(&raw).map(Some),
        None => Ok(None),
    }
}

fn spawn_browser_hint_listener(addr: String, state: Arc<BrowserHintState>) {
    tokio::spawn(async move {
        let listener = match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => {
                tracing::info!(%addr, "listening for local browser domain hints");
                l
            }
            Err(err) => {
                tracing::warn!(%addr, error = %err, "failed to bind browser domain hint listener");
                return;
            }
        };
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                continue;
            };
            let st = Arc::clone(&state);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, resp_body) = if first_line.starts_with("POST /local-browser-hint ") {
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                    match parse_browser_hint_json(body) {
                        Ok(domain) => {
                            let (now_ms, _) = local_now();
                            st.update(domain, now_ms);
                            ("200 OK", "{\"ok\":true}")
                        }
                        Err(msg) => ("400 Bad Request", msg),
                    }
                } else {
                    ("404 Not Found", "{\"error\":\"not found\"}")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
}

fn push_unique_exe(target: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let exe = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .trim();
    if exe.is_empty() {
        return;
    }
    if !target.iter().any(|existing| existing.eq_ignore_ascii_case(exe)) {
        target.push(exe.to_owned());
    }
}

fn parse_ignore_file_contents(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let clean = line.trim_start_matches('\u{FEFF}').trim();
        if clean.is_empty() || clean.starts_with('#') {
            continue;
        }
        push_unique_exe(&mut out, clean);
    }
    out
}

fn init_logging(
    log_path: &PathBuf,
    mirror_console: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let file = RotatingFile::open_default(log_path)?;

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

    #[test]
    fn ignore_apps_watcher_parses_comments_dedupes_and_reloads_on_change() {
        let dir = std::env::temp_dir().join(format!(
            "telemetry_ignore_watcher_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ignore_path = dir.join("ignore-apps.txt");

        let mut watcher =
            IgnoreAppsWatcher::new(vec!["KeePassXC.exe".to_owned()], ignore_path.clone());

        // Missing file still returns CLI list on first load, then None while unchanged.
        assert_eq!(
            watcher.reload_if_changed(),
            Some(vec!["KeePassXC.exe".to_owned()])
        );
        assert_eq!(watcher.reload_if_changed(), None);

        // Creating ignore-apps.txt reloads, strips comments/BOM/paths, and deduplicates.
        std::fs::write(
            &ignore_path,
            "\u{FEFF}# Password managers & private browsers\nkeepassxc.exe\nC:\\Tools\\Bitwarden.exe\n\nTor.exe\n",
        )
        .unwrap();
        let updated = watcher.reload_if_changed().unwrap();
        assert_eq!(
            updated,
            vec![
                "KeePassXC.exe".to_owned(),
                "Bitwarden.exe".to_owned(),
                "Tor.exe".to_owned()
            ]
        );
        assert_eq!(watcher.reload_if_changed(), None);

        // Deleting file reloads back to CLI-only list.
        std::fs::remove_file(&ignore_path).unwrap();
        assert_eq!(
            watcher.reload_if_changed(),
            Some(vec!["KeePassXC.exe".to_owned()])
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn browser_hint_parser_validates_hostname_and_clears_on_incognito() {
        assert_eq!(
            parse_browser_hint_json(r#"{"domain":"GitHub.com","incognito":false}"#),
            Ok(Some("github.com".to_owned()))
        );
        assert_eq!(
            parse_browser_hint_json(r#"{"domain":"secret.com","incognito":true}"#),
            Ok(None)
        );
        assert!(
            parse_browser_hint_json(r#"{"domain":"https://github.com/user/repo","incognito":false}"#)
                .is_err()
        );
        assert!(
            parse_browser_hint_json(r#"{"domain":"github.com?q=1","incognito":false}"#).is_err()
        );
    }
}
