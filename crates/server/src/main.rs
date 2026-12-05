mod db;

use std::{net::SocketAddr, path::PathBuf};

use axum::{Router, response::Html, routing::get};
use telemetry_core::PROJECT_NAME;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,telemetry_server=debug")),
        )
        .init();

    let db_path = std::env::var("TELEMETRY_DB_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("telemetry-dev.db"));
    let _pool = db::open_pool(&db_path)
        .await
        .expect("failed to open SQLite database and run migrations");
    tracing::info!(path = %db_path.display(), "database ready (WAL + migrations applied)");

    // Default to loopback so the server never accidentally exposes itself on 0.0.0.0.
    // On the Inspiron, TELEMETRY_BIND is set to <tailscale-ip>:8080 in /etc/telemetry-hub/env.
    let bind_raw = std::env::var("TELEMETRY_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let addr: SocketAddr = bind_raw
        .parse()
        .expect("TELEMETRY_BIND must be a valid socket address like 100.x.y.z:8080");

    let app = Router::new()
        .route("/", get(hello_world))
        .route("/health", get(health));

    let listener = TcpListener::bind(addr)
        .await
        .expect("failed to bind TCP listener");

    tracing::info!(%addr, "listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server exited with error");
}

async fn hello_world() -> Html<String> {
    Html(format!(
        "<!doctype html>
<html lang=\"en\">
<head>
  <meta charset=\"utf-8\">
  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
  <title>{PROJECT_NAME}</title>
</head>
<body>
  <main>
    <h1>{PROJECT_NAME}</h1>
    <p>Hello over Tailscale! Phase 0 is alive.</p>
  </main>
</body>
</html>"
    ))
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
