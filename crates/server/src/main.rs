mod api;
mod coverage;
mod dashboard;
mod db;
mod devices;
mod ingest;
mod listenbrainz;
mod queries;
mod rollups;

use std::{net::SocketAddr, path::PathBuf};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post},
};
use clap::{Parser, Subcommand, ValueEnum};
use sqlx::SqlitePool;
use telemetry_core::{DeviceKind, MAX_INGEST_BODY_BYTES};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "telemetry-server", about = "Personal Telemetry Hub server")]
struct Cli {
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
    /// Rebuild the derived per-device daily coverage cache from events.
    Coverage,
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
    Router::new()
        .route("/", get(dashboard::index))
        .route("/partials/events", get(dashboard::events_partial))
        .route("/static/htmx.min.js", get(dashboard::htmx_js))
        .route("/health", get(health))
        .route(
            "/v1/ingest",
            post(ingest::handle_ingest).layer(DefaultBodyLimit::max(MAX_INGEST_BODY_BYTES)),
        )
        .route("/v1/events", get(api::get_events))
        .route("/v1/devices", get(api::get_devices))
        .route("/v1/coverage", get(api::get_coverage))
        .route("/v1/connectors", get(api::get_connectors))
        .with_state(pool)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cli = Cli::parse();

    match cli.command {
        None => {
            let bind_raw =
                std::env::var("TELEMETRY_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
            let bind: SocketAddr = bind_raw
                .parse()
                .expect("TELEMETRY_BIND must be a valid socket address like 100.x.y.z:8080");
            run_server(&cli.db_path, bind).await?;
        }
        Some(Command::Serve { bind }) => {
            run_server(&cli.db_path, bind).await?;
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
        Some(Command::Coverage) => {
            let pool = db::open_pool(&cli.db_path).await?;
            let rows = coverage::rebuild_all(&pool).await?;
            println!("Rebuilt {rows} daily coverage rows from events.");
        }
    }

    Ok(())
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
    }
    Ok(())
}

async fn run_server(
    db_path: &PathBuf,
    addr: SocketAddr,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,telemetry_server=debug")),
        )
        .init();

    let pool = db::open_pool(db_path).await?;
    tracing::info!(path = %db_path.display(), "database ready (WAL + migrations applied)");

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let poller_handle = match listenbrainz::ListenBrainzConfig::from_env() {
        Ok(Some(lb_cfg)) => Some(listenbrainz::spawn_poller(
            pool.clone(),
            lb_cfg,
            shutdown_rx,
        )),
        Ok(None) => {
            tracing::info!("LISTENBRAINZ_USER not set; ListenBrainz poller disabled");
            None
        }
        Err(err) => return Err(err.into()),
    };

    let app = build_router(pool);
    let listener = TcpListener::bind(addr).await?;
    tracing::info!(%addr, "listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    let _ = shutdown_tx.send(true);
    if let Some(handle) = poller_handle {
        let _ = handle.await;
    }

    Ok(())
}

async fn health() -> &'static str {
    "ok"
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

    tracing::info!("shutdown signal received");
}
