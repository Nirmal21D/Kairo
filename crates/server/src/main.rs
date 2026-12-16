mod analytics;
mod api;
mod auth;
mod calendar;
mod charts;
mod coverage;
mod dashboard;
mod db;
mod devices;
mod doomscroll;
mod github;
mod icons;
mod ingest;
mod listenbrainz;
mod purge;
mod queries;
mod rollups;
mod sleep;

use std::{
    ffi::OsString,
    io::{ErrorKind, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post},
};
use clap::{Parser, Subcommand, ValueEnum};
use sqlx::SqlitePool;
use telemetry_core::{DeviceKind, MAX_INGEST_BODY_BYTES, logging::RotatingFile};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "telemetry-server", about = "Kairo telemetry server")]
struct Cli {
    /// Optional path to a KEY=VALUE env file (e.g. %LOCALAPPDATA%\PersonalTelemetryHub\server.env).
    /// Variables already set in the process environment take precedence.
    #[arg(long, env = "TELEMETRY_ENV_FILE", global = true)]
    env_file: Option<PathBuf>,

    /// Path to the SQLite database file.
    #[arg(
        long,
        env = "TELEMETRY_DB_PATH",
        default_value = "telemetry-dev.db",
        global = true
    )]
    db_path: PathBuf,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP server (default when no subcommand is specified).
    Serve {
        /// Socket address to bind (Tailscale IP in production, loopback by default).
        #[arg(long, env = "TELEMETRY_BIND", default_value = "127.0.0.1:8080")]
        bind: SocketAddr,

        /// Optional file path for server logs (recommended when running via Task Scheduler).
        #[arg(long, env = "TELEMETRY_SERVER_LOG")]
        log_path: Option<PathBuf>,

        /// Detach console window on Windows after startup (for Task Scheduler runs).
        #[arg(long, default_value_t = false)]
        background: bool,

        /// Optional stop-file path; creating this file triggers graceful server shutdown.
        #[arg(long, env = "TELEMETRY_SERVER_STOP_FILE")]
        stop_file: Option<PathBuf>,
    },
    /// Manage registered devices and revocable ingest tokens.
    Device {
        #[command(subcommand)]
        action: DeviceAction,
    },
    /// Create a consistent WAL-safe SQLite snapshot via VACUUM INTO.
    Backup {
        /// Output snapshot file path (must not already exist unless --overwrite is set).
        #[arg(long)]
        out: PathBuf,
        /// Atomically replace an existing snapshot file at --out.
        #[arg(long, default_value_t = false)]
        overwrite: bool,
    },
    /// Verify a SQLite database or restored snapshot (PRAGMA integrity_check + row counts).
    Verify,
    /// Rebuild hourly and daily rollups from existing events (non-destructive).
    Rollups,
    /// Rebuild (or explain) derived per-device daily coverage from events.
    Coverage {
        /// Print an interval-by-interval breakdown with bounding events instead of rebuilding.
        #[arg(long, default_value_t = false)]
        explain: bool,
        /// Filter explanation to a specific device name or ID.
        #[arg(long)]
        device: Option<String>,
        /// Filter explanation to a specific local day (YYYY-MM-DD).
        #[arg(long)]
        day: Option<String>,
    },
    /// Redact (default) or delete all stored events referencing an executable name.
    PurgeApp {
        /// Executable name to purge (case-insensitive, e.g. KeePassXC.exe).
        exe: String,
        /// Delete matching app_focus/screen_session rows and strip top_processes instead of redacting to "(private)".
        #[arg(long, default_value_t = false)]
        delete: bool,
        /// Show exact counts of what would change without modifying the database.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Confirm destructive write (required unless --dry-run is set).
        #[arg(long, default_value_t = false)]
        yes: bool,
    },
    /// Prune raw system_sample events older than N days while preserving rollups.
    Prune {
        /// Retention window in days; system_sample events older than this are pruned.
        #[arg(long, default_value_t = 30)]
        older_than_days: i64,
        /// Show counts of what would be pruned without modifying the database.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Confirm destructive prune (required unless --dry-run is set).
        #[arg(long, default_value_t = false)]
        yes: bool,
    },
    /// View or update persisted doomscroll rules (feed packages and threshold).
    Doomscroll {
        #[command(subcommand)]
        action: DoomscrollAction,
    },
    /// Configure or rotate the owner password used to protect the web dashboard and read APIs.
    SetPassword {
        /// New owner password (min 8 chars). Omit to enter interactively via stdin.
        #[arg(long)]
        password: Option<String>,
    },
}

#[derive(Subcommand)]
enum DoomscrollAction {
    /// Print the active doomscroll package list and minute threshold.
    Get,
    /// Save a new doomscroll package list and/or threshold to SQLite (takes effect immediately).
    Set {
        /// Comma-separated feed app packages.
        #[arg(long)]
        packages: Option<String>,
        /// Minimum continuous duration in minutes (1..720).
        #[arg(long)]
        threshold_mins: Option<i64>,
    },
}

#[derive(Subcommand)]
enum DeviceAction {
    /// Register a new device and print its one-time bearer token to stdout.
    Add {
        name: String,
        #[arg(long, value_enum, default_value_t = CliDeviceKind::Laptop)]
        kind: CliDeviceKind,
    },
    /// List registered devices and their status.
    List,
    /// Revoke an active device token by device ID or name.
    Revoke { target: String },
    /// Issue a fresh bearer token for an existing device (active or revoked), invalidating the old one.
    Rotate { target: String },
}

#[derive(Clone, Copy, ValueEnum)]
enum CliDeviceKind {
    Laptop,
    Phone,
    Server,
    Other,
}

impl From<CliDeviceKind> for DeviceKind {
    fn from(value: CliDeviceKind) -> Self {
        match value {
            CliDeviceKind::Laptop => Self::Laptop,
            CliDeviceKind::Phone => Self::Phone,
            CliDeviceKind::Server => Self::Server,
            CliDeviceKind::Other => Self::Other,
        }
    }
}

/// Builds the Axum router with shared SQLite state and body-size guardrails.
pub fn build_router(pool: SqlitePool) -> Router {
    let protected = Router::new()
        .route("/", get(dashboard::index))
        .route("/partials/events", get(dashboard::events_partial))
        .route("/settings/doomscroll", post(dashboard::update_doomscroll_settings))
        .route("/devices/pair/start", post(dashboard::start_device_pairing))
        .route("/devices/revoke", post(dashboard::revoke_device_handler))
        .route("/sleep/override", post(dashboard::update_sleep_override))
        .route("/v1/events", get(api::get_events))
        .route("/v1/devices", get(api::get_devices))
        .route("/v1/coverage", get(api::get_coverage))
        .route("/v1/connectors", get(api::get_connectors))
        .route("/v1/doomscroll", get(api::get_doomscroll))
        .route("/v1/sleep", get(api::get_sleep))
        .route("/v1/analytics", get(api::get_analytics))
        .layer(axum::middleware::from_fn_with_state(
            pool.clone(),
            auth::require_owner_auth,
        ));

    Router::new()
        .merge(protected)
        .route("/login", get(auth::login_page).post(auth::login_submit))
        .route("/logout", post(auth::logout_submit))
        .route("/static/htmx.min.js", get(dashboard::htmx_js))
        .route("/assets/htmx.min.js", get(dashboard::htmx_js))
        .route("/assets/uPlot.iife.min.js", get(dashboard::uplot_js))
        .route("/assets/uPlot.min.css", get(dashboard::uplot_css))
        .route("/health", get(health))
        .route("/v1/pair/claim", post(api::post_pair_claim))
        .route(
            "/v1/ingest",
            post(ingest::handle_ingest).layer(DefaultBodyLimit::max(MAX_INGEST_BODY_BYTES)),
        )
        .with_state(pool)
}

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Load --env-file BEFORE Tokio spawns worker threads so mutating process env is single-threaded.
    if let Some(env_path) = find_env_file_arg() {
        load_env_file(&env_path)?;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async_main())
}

fn find_env_file_arg() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--env-file" {
            return args.next().map(PathBuf::from);
        }
        if let Some(s) = arg.to_str()
            && let Some(val) = s.strip_prefix("--env-file=")
        {
            return Some(PathBuf::from(val));
        }
    }
    std::env::var_os("TELEMETRY_ENV_FILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn load_env_file(path: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read env file '{}': {e}", path.display()))?;
    // Strip UTF-8 BOM if written by Windows PowerShell 5.1 Set-Content -Encoding UTF8.
    let content = raw.trim_start_matches('\u{FEFF}');
    for (idx, line) in content.lines().enumerate() {
        if let Some((key, val)) = parse_env_line(line)
            .map_err(|e| format!("{}:{}: {e}", path.display(), idx + 1))?
            && std::env::var_os(&key).is_none()
        {
            // SAFETY: Called in main() before Tokio runtime or any background thread is spawned.
            unsafe {
                std::env::set_var(OsString::from(key), OsString::from(val));
            }
        }
    }
    Ok(())
}

fn parse_env_line(line: &str) -> Result<Option<(String, String)>, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Ok(None);
    }
    let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
        return Err("expected KEY=VALUE".to_owned());
    };
    let key = raw_key.trim();
    if key.is_empty() {
        return Err("empty key before '='".to_owned());
    }
    let val_trimmed = raw_val.trim();
    let val = if (val_trimmed.starts_with('"') && val_trimmed.ends_with('"') && val_trimmed.len() >= 2)
        || (val_trimmed.starts_with('\'') && val_trimmed.ends_with('\'') && val_trimmed.len() >= 2)
    {
        val_trimmed[1..val_trimmed.len() - 1].to_owned()
    } else {
        val_trimmed.to_owned()
    };
    Ok(Some((key.to_owned(), val)))
}

async fn async_main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cli = Cli::parse();
    let _ = &cli.env_file;

    match cli.command {
        None => {
            let bind_raw =
                std::env::var("TELEMETRY_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
            let bind: SocketAddr = bind_raw
                .parse()
                .expect("TELEMETRY_BIND must be a valid socket address like 100.x.y.z:8080");
            let log_path = std::env::var_os("TELEMETRY_SERVER_LOG")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            let stop_file = std::env::var_os("TELEMETRY_SERVER_STOP_FILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            run_server(&cli.db_path, bind, log_path.as_deref(), false, stop_file.as_deref()).await?;
        }
        Some(Command::Serve {
            bind,
            log_path,
            background,
            stop_file,
        }) => {
            run_server(&cli.db_path, bind, log_path.as_deref(), background, stop_file.as_deref()).await?;
        }
        Some(Command::Device { action }) => {
            let pool = db::open_pool(&cli.db_path).await?;
            handle_device_cli(&pool, action).await?;
        }
        Some(Command::Backup { out, overwrite }) => {
            let pool = db::open_existing_pool_no_migrate(&cli.db_path).await?;
            db::backup_database(&pool, &out, overwrite).await?;
            let summary = db::verify_database(&out).await?;
            println!(
                "Snapshot written to {} (integrity_check={}, devices={}, raw_events={}, events={}, connector_state={}, coverage={})",
                out.display(),
                summary.integrity_check,
                summary.devices_count,
                summary.raw_events_count,
                summary.events_count,
                summary.connector_state_count,
                summary.coverage_count,
            );
            if summary.integrity_check != "ok" {
                return Err(format!(
                    "backup snapshot integrity check failed: {}",
                    summary.integrity_check
                )
                .into());
            }
        }
        Some(Command::Verify) => {
            let summary = db::verify_database(&cli.db_path).await?;
            println!("path: {}", cli.db_path.display());
            println!("integrity_check: {}", summary.integrity_check);
            println!("devices:         {}", summary.devices_count);
            println!("raw_events:      {}", summary.raw_events_count);
            println!("events:          {}", summary.events_count);
            println!("connector_state: {}", summary.connector_state_count);
            println!("coverage:        {}", summary.coverage_count);
            if summary.integrity_check != "ok" {
                return Err(format!("SQLite integrity check failed: {}", summary.integrity_check).into());
            }
        }
        Some(Command::Rollups) => {
            let pool = db::open_pool(&cli.db_path).await?;
            let rows = rollups::rebuild_rollups(&pool).await?;
            println!("Rebuilt {rows} rollup rows in event_rollups (events untouched).");
        }
        Some(Command::Coverage { explain, device, day }) => {
            if explain {
                let pool = db::open_readonly_pool(&cli.db_path).await?;
                let now_ms = devices::now_utc_ms();
                let reports = coverage::explain_filtered(
                    &pool,
                    device.as_deref(),
                    day.as_deref(),
                    now_ms,
                )
                .await?;
                print_coverage_explanation(&reports);
            } else {
                let pool = db::open_pool(&cli.db_path).await?;
                let rows = coverage::rebuild_all(&pool).await?;
                println!("Rebuilt {rows} daily coverage rows from events.");
            }
        }
        Some(Command::PurgeApp {
            exe,
            delete,
            dry_run,
            yes,
        }) => {
            if !dry_run && !yes {
                return Err(
                    "Refusing to modify database without --yes (run with --dry-run first to inspect affected rows)."
                        .into(),
                );
            }
            let mode = if delete {
                purge::PurgeMode::Delete
            } else {
                purge::PurgeMode::Redact
            };
            let pool = if dry_run {
                db::open_readonly_pool(&cli.db_path).await?
            } else {
                db::open_pool(&cli.db_path).await?
            };
            let rep = purge::purge_app(&pool, &exe, mode, dry_run).await?;
            let action_label = if dry_run {
                if delete {
                    "DRY RUN (would delete)"
                } else {
                    "DRY RUN (would redact to \"(private)\")"
                }
            } else if delete {
                "Deleted"
            } else {
                "Redacted to \"(private)\""
            };
            println!("{action_label} for executable '{}':", rep.target_exe);
            println!("  events (app_focus/screen_session): {}", rep.events_app_rows);
            println!("  events (system_sample top_processes): {}", rep.events_sample_rows);
            println!("  raw_events (app payloads):            {}", rep.raw_events_app_rows);
            println!("  raw_events (sample top_processes):    {}", rep.raw_events_sample_rows);
            println!("  event_rollups (subject rows):         {}", rep.rollup_rows);
            println!();
            println!(
                "Note: Existing backups/snapshots (such as restic archives or telemetry-snapshot.db copies) still contain unpurged copies of '{}' until pruned or recreated.",
                rep.target_exe
            );
        }
        Some(Command::Prune {
            older_than_days,
            dry_run,
            yes,
        }) => {
            if !dry_run && !yes {
                return Err(
                    "Refusing to prune without --yes (run with --dry-run first to inspect affected rows)."
                        .into(),
                );
            }
            let pool = if dry_run {
                db::open_readonly_pool(&cli.db_path).await?
            } else {
                db::open_pool(&cli.db_path).await?
            };
            let rep = rollups::prune_old_system_samples(&pool, older_than_days, dry_run).await?;
            let label = if rep.dry_run {
                "DRY RUN (would prune)"
            } else {
                "Pruned"
            };
            println!(
                "{label} system_sample events older than {} days (cutoff_utc_ms={}):",
                rep.older_than_days, rep.cutoff_utc_ms
            );
            println!("  matching events:       {}", rep.matching_events);
            println!("  deleted events:        {}", rep.deleted_events);
            println!("  deleted raw_events:    {}", rep.deleted_raw_events);
            println!("  rollup rows preserved: {}", rep.rollup_rows_preserved);
        }
        Some(Command::Doomscroll { action }) => match action {
            DoomscrollAction::Get => {
                let pool = db::open_readonly_pool(&cli.db_path).await?;
                let cfg = doomscroll::load_effective_config(&pool).await?;
                println!("threshold_mins: {}", cfg.threshold_mins);
                println!("packages:       {}", cfg.packages.join(", "));
            }
            DoomscrollAction::Set {
                packages,
                threshold_mins,
            } => {
                if packages.is_none() && threshold_mins.is_none() {
                    return Err("pass at least --packages or --threshold-mins".into());
                }
                let pool = db::open_pool(&cli.db_path).await?;
                let cfg =
                    doomscroll::save_config(&pool, packages.as_deref(), threshold_mins).await?;
                println!("Saved doomscroll settings (takes effect immediately without restart):");
                println!("  threshold_mins: {}", cfg.threshold_mins);
                println!("  packages:       {}", cfg.packages.join(", "));
            }
        },
        Some(Command::SetPassword { password }) => {
            let pw = match password {
                Some(p) => p,
                None => {
                    eprint!("Enter new owner password (min 8 chars): ");
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    line.trim_end_matches(&['\r', '\n'][..]).to_owned()
                }
            };
            let pool = db::open_pool(&cli.db_path).await?;
            auth::set_owner_password(&pool, &pw).await?;
            println!("Owner password saved. Dashboard and read APIs now require authentication.");
        }
    }

    Ok(())
}

fn print_coverage_explanation(reports: &[coverage::ExplainedDayCoverage]) {
    if reports.is_empty() {
        println!("No matching coverage intervals found.");
        return;
    }

    for rep in reports {
        let tz = rep.summary.tz_offset_secs;
        let span_secs = (rep.window_end_utc_ms - rep.window_start_utc_ms) / 1000;
        println!(
            "Device: {} ({}) | Day: {} | Window: {} -> {} ({} / {}s)",
            rep.device_name,
            rep.summary.device_id,
            rep.summary.day,
            dashboard::format_local_time(rep.window_start_utc_ms, tz),
            dashboard::format_local_time(rep.window_end_utc_ms, tz),
            dashboard::format_duration(rep.window_end_utc_ms - rep.window_start_utc_ms),
            span_secs
        );
        println!(
            "Anchors: created_at={} | first_event={} | events={}",
            dashboard::format_local_time(rep.device_created_at_utc_ms, tz),
            dashboard::format_local_time(rep.first_event_utc_ms, tz),
            rep.summary.event_count,
        );
        let asleep_label =
            coverage::CoverageCategory::DeviceAsleepOrOff.label_for_device(&rep.device_kind);
        println!(
            "Totals: observed={}s ({}) | {}={}s ({}) | paused={}s ({}) | agent not running={}s ({}) | pending={}s ({}) | missing={}s ({})",
            rep.summary.observed_secs,
            dashboard::format_duration(rep.summary.observed_secs * 1000),
            asleep_label,
            rep.summary.asleep_secs,
            dashboard::format_duration(rep.summary.asleep_secs * 1000),
            rep.summary.paused_secs,
            dashboard::format_duration(rep.summary.paused_secs * 1000),
            rep.summary.agent_stopped_secs,
            dashboard::format_duration(rep.summary.agent_stopped_secs * 1000),
            rep.pending_secs,
            dashboard::format_duration(rep.pending_secs * 1000),
            rep.summary.missing_secs,
            dashboard::format_duration(rep.summary.missing_secs * 1000),
        );
        for seg in &rep.segments {
            let dur_ms = seg.end_utc_ms.saturating_sub(seg.start_utc_ms);
            let dur_s = dur_ms / 1000;
            println!(
                "  {} -> {} | {:<17} | {:>5}s ({:<6}) | {} -> {}",
                dashboard::format_local_time(seg.start_utc_ms, tz),
                dashboard::format_local_time(seg.end_utc_ms, tz),
                seg.category.label_for_device(&rep.device_kind),
                dur_s,
                dashboard::format_duration(dur_ms),
                seg.start_event,
                seg.end_event,
            );
        }
        println!();
    }
}

async fn handle_device_cli(
    pool: &SqlitePool,
    action: DeviceAction,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    match action {
        DeviceAction::Add { name, kind } => {
            let created = devices::create_device(pool, &name, kind.into()).await?;
            println!("Device registered:");
            println!("  id:     {}", created.id);
            println!("  name:   {}", created.name);
            println!("  kind:   {}", created.kind.as_str());
            println!("  prefix: {}", created.token_prefix);
            println!();
            println!("Bearer token (shown ONCE - copy to device config now; never logged):");
            println!("  {}", created.plaintext_token);
        }
        DeviceAction::List => {
            let rows = devices::list_devices(pool).await?;
            if rows.is_empty() {
                println!("No devices registered.");
                return Ok(());
            }
            for row in rows {
                let status = if row.revoked_at_utc_ms.is_some() {
                    "revoked"
                } else {
                    "active"
                };
                let last_seen = row
                    .last_seen_utc_ms
                    .map(|ms| ms.to_string())
                    .unwrap_or_else(|| "-".to_owned());
                println!(
                    "{} | name={} | kind={} | prefix={} | status={} | last_epoch={} | last_seq={} | last_seen_utc_ms={}",
                    row.id,
                    row.name,
                    row.kind,
                    row.token_prefix,
                    status,
                    row.last_epoch.as_deref().unwrap_or("-"),
                    row.last_seq,
                    last_seen,
                );
            }
        }
        DeviceAction::Revoke { target } => {
            if devices::revoke_device(pool, &target).await? {
                println!("Revoked device '{target}'. Historical events are preserved.");
            } else {
                println!("No active device matched '{target}'.");
            }
        }
        DeviceAction::Rotate { target } => {
            let Some(rotated) = devices::rotate_device_token(pool, &target).await? else {
                return Err(format!("no device matched '{target}'").into());
            };
            println!("Device token rotated:");
            println!("  id:     {}", rotated.id);
            println!("  name:   {}", rotated.name);
            println!("  kind:   {}", rotated.kind);
            println!("  prefix: {}", rotated.token_prefix);
            if rotated.was_revoked {
                println!("  status: re-activated (previous revocation cleared)");
            }
            println!();
            println!("New bearer token (shown ONCE - update device config now; never logged):");
            println!("  {}", rotated.plaintext_token);
        }
    }
    Ok(())
}

#[derive(Clone)]
struct ServerLogSink {
    file: Option<Arc<Mutex<RotatingFile>>>,
    mirror_stderr: bool,
}

impl Write for ServerLogSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(f) = &self.file {
            f.lock().unwrap().write_all(buf)?;
        }
        if self.mirror_stderr {
            let _ = std::io::stderr().write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(f) = &self.file {
            f.lock().unwrap().flush()?;
        }
        if self.mirror_stderr {
            let _ = std::io::stderr().flush();
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ServerLogSink {
    type Writer = ServerLogSink;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn init_server_logging(
    log_path: Option<&Path>,
    background: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let file = if let Some(path) = log_path {
        Some(Arc::new(Mutex::new(RotatingFile::open_default(path)?)))
    } else {
        None
    };

    let mirror_stderr = !background || file.is_none();
    let sink = ServerLogSink {
        file,
        mirror_stderr,
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,telemetry_server=debug")),
        )
        .with_ansi(log_path.is_none() && !background)
        .with_writer(sink)
        .init();

    Ok(())
}

#[cfg(windows)]
fn detach_console_if_background(background: bool) {
    if background {
        unsafe {
            windows_sys::Win32::System::Console::FreeConsole();
        }
    }
}

#[cfg(not(windows))]
fn detach_console_if_background(_background: bool) {}

async fn bind_with_retry(
    addr: SocketAddr,
    retry_delay: Duration,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<Option<TcpListener>, std::io::Error> {
    loop {
        match TcpListener::bind(addr).await {
            Ok(listener) => return Ok(Some(listener)),
            Err(err) if err.kind() == ErrorKind::AddrNotAvailable => {
                tracing::warn!(
                    %addr,
                    retry_secs = retry_delay.as_secs(),
                    "bind address not available yet (waiting for Tailscale interface); retrying"
                );
                tokio::select! {
                    _ = tokio::time::sleep(retry_delay) => {}
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            return Ok(None);
                        }
                    }
                }
            }
            Err(err) => return Err(err),
        }
    }
}

async fn run_server(
    db_path: &Path,
    addr: SocketAddr,
    log_path: Option<&Path>,
    background: bool,
    stop_file_override: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    detach_console_if_background(background);
    init_server_logging(log_path, background)?;

    let stop_file = stop_file_override.map(PathBuf::from).unwrap_or_else(|| {
        db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("server.stop")
    });
    let _ = std::fs::remove_file(&stop_file);

    let pool = db::open_pool(db_path).await?;
    tracing::info!(path = %db_path.display(), "database ready (WAL + migrations applied)");

    let auth_cfg = auth::load_auth_config(&pool).await?;
    if auth_cfg.trust_tailscale_serve && !addr.ip().is_loopback() {
        return Err(format!(
            "Refusing to start: KAIRO_TRUST_TAILSCALE_SERVE=true requires a loopback --bind address (got {addr}) to prevent header spoofing."
        )
        .into());
    }
    if !auth_cfg.is_enforced() && !addr.ip().is_loopback() {
        tracing::warn!(
            %addr,
            "Dashboard and read APIs have no owner password configured; run 'telemetry-server set-password' to require login"
        );
    }

    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let signal_tx = shutdown_tx.clone();
    let stop_file_watch = stop_file.clone();
    tokio::spawn(async move {
        shutdown_signal(&stop_file_watch).await;
        let _ = signal_tx.send(true);
    });

    let Some(listener) =
        bind_with_retry(addr, Duration::from_secs(3), &mut shutdown_rx).await?
    else {
        tracing::info!("shutdown received before bind completed");
        return Ok(());
    };

    let poller_handle = match listenbrainz::ListenBrainzConfig::from_env() {
        Ok(Some(lb_cfg)) => Some(listenbrainz::spawn_poller(
            pool.clone(),
            lb_cfg,
            shutdown_rx.clone(),
        )),
        Ok(None) => {
            tracing::info!("LISTENBRAINZ_USER not set; ListenBrainz poller disabled");
            None
        }
        Err(err) => return Err(err.into()),
    };

    let github_handle = match github::GitHubConfig::from_env() {
        Ok(Some(gh_cfg)) => Some(github::spawn_poller(
            pool.clone(),
            gh_cfg,
            shutdown_rx.clone(),
        )),
        Ok(None) => {
            tracing::info!("GITHUB_USER not set; GitHub poller disabled");
            None
        }
        Err(err) => return Err(err.into()),
    };

    let calendar_handle = match calendar::CalendarConfig::from_env() {
        Ok(Some(cal_cfg)) => Some(calendar::spawn_poller(
            pool.clone(),
            cal_cfg,
            shutdown_rx.clone(),
        )),
        Ok(None) => {
            tracing::info!("GCAL_ICS_URL not set; Calendar poller disabled");
            None
        }
        Err(err) => return Err(err.into()),
    };

    let auto_prune_days = std::env::var("KAIRO_AUTO_PRUNE_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|d| *d > 0);
    if let Some(days) = auto_prune_days {
        tracing::info!(days, "automated system_sample pruning enabled");
    }
    let rollup_handle =
        rollups::spawn_periodic_rollups(pool.clone(), auto_prune_days, shutdown_rx.clone());

    let app = build_router(pool);
    tracing::info!(%addr, "listening");

    serve_until_shutdown(listener, app, shutdown_rx.clone(), Duration::from_secs(2)).await?;

    let _ = shutdown_tx.send(true);
    if tokio::time::timeout(Duration::from_secs(2), rollup_handle)
        .await
        .is_err()
    {
        tracing::warn!("periodic rollup task did not stop within 2s; exiting anyway");
    }
    if let Some(handle) = poller_handle {
        if tokio::time::timeout(Duration::from_secs(2), handle).await.is_err() {
            tracing::warn!("ListenBrainz poller did not stop within 2s; exiting anyway");
        }
    }
    if let Some(handle) = github_handle {
        if tokio::time::timeout(Duration::from_secs(2), handle).await.is_err() {
            tracing::warn!("GitHub poller did not stop within 2s; exiting anyway");
        }
    }
    if let Some(handle) = calendar_handle {
        if tokio::time::timeout(Duration::from_secs(2), handle).await.is_err() {
            tracing::warn!("Calendar poller did not stop within 2s; exiting anyway");
        }
    }

    tracing::info!("server stopped");
    Ok(())
}

async fn wait_for_shutdown_flag(rx: &mut tokio::sync::watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            break;
        }
    }
}

async fn serve_until_shutdown(
    listener: TcpListener,
    app: axum::Router,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    grace_period: Duration,
) -> std::io::Result<()> {
    let mut serve_shutdown_rx = shutdown_rx.clone();
    let serve_fut = std::future::IntoFuture::into_future(
        axum::serve(listener, app).with_graceful_shutdown(async move {
            wait_for_shutdown_flag(&mut serve_shutdown_rx).await;
        }),
    );
    tokio::pin!(serve_fut);

    tokio::select! {
        res = &mut serve_fut => return res,
        _ = wait_for_shutdown_flag(&mut shutdown_rx) => {}
    }

    match tokio::time::timeout(grace_period, &mut serve_fut).await {
        Ok(res) => res,
        Err(_) => {
            tracing::warn!(
                grace_ms = grace_period.as_millis() as u64,
                "HTTP graceful shutdown timed out with open keep-alive sockets; closing server"
            );
            Ok(())
        }
    }
}

async fn health() -> &'static str {
    "ok"
}

async fn shutdown_signal(stop_file: &Path) {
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

    tracing::info!("shutdown signal received");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_env_line_handles_comments_quotes_and_equals_in_values() {
        assert_eq!(parse_env_line("").unwrap(), None);
        assert_eq!(parse_env_line("  # comment ").unwrap(), None);
        assert_eq!(
            parse_env_line("LISTENBRAINZ_USER=example_user").unwrap(),
            Some(("LISTENBRAINZ_USER".to_owned(), "example_user".to_owned()))
        );
        assert_eq!(
            parse_env_line("LISTENBRAINZ_CONTACT=\"me@example.com\"").unwrap(),
            Some(("LISTENBRAINZ_CONTACT".to_owned(), "me@example.com".to_owned()))
        );
        assert_eq!(
            parse_env_line("\u{FEFF}TELEMETRY_DB_PATH=test.db".trim_start_matches('\u{FEFF}')).unwrap(),
            Some(("TELEMETRY_DB_PATH".to_owned(), "test.db".to_owned()))
        );
        assert!(parse_env_line("NO_EQUALS_LINE").is_err());
    }

    #[tokio::test]
    async fn bind_with_retry_stops_cleanly_on_shutdown_when_addr_unavailable() {
        // 192.0.2.1 is TEST-NET-1 (unassigned locally), triggering AddrNotAvailable.
        let unroutable: SocketAddr = "192.0.2.1:8080".parse().unwrap();
        let (tx, mut rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = tx.send(true);
        });

        let res = bind_with_retry(unroutable, Duration::from_millis(20), &mut rx)
            .await
            .unwrap();
        assert!(res.is_none());
    }

    #[tokio::test]
    async fn server_stop_file_triggers_graceful_shutdown_and_cleans_up_marker() {
        let stop_path = std::env::temp_dir().join(format!(
            "telemetry_server_stop_{}.stop",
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
            .expect("server shutdown_signal should complete promptly on stop file");
        assert!(!stop_path.exists());
    }

    #[tokio::test]
    async fn serve_until_shutdown_exits_promptly_even_with_idle_keepalive_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let db_path = std::env::temp_dir().join(format!(
            "telemetry_server_keepalive_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pool = db::open_pool(&db_path).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::watch::channel(false);

        let server_task = tokio::spawn(serve_until_shutdown(
            listener,
            build_router(pool.clone()),
            rx,
            Duration::from_millis(150),
        ));

        // Open an HTTP/1.1 keep-alive connection and leave the socket open.
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 256];
        let n = client.read(&mut buf).await.unwrap();
        assert!(std::str::from_utf8(&buf[..n]).unwrap().contains("200 OK"));

        let _ = tx.send(true);
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("server should not hang indefinitely on idle keep-alive socket")
            .unwrap()
            .unwrap();

        drop(client);
        pool.close().await;
        let _ = std::fs::remove_file(&db_path);
    }
}
