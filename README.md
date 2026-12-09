<p align="center">
  <img src="android/app/src/main/res/drawable-nodpi/kairo_icon_preview.png" alt="Kairo circuit mark using 回路 kanji" width="144">
</p>

# Kairo

**A private, self-hosted hub for understanding your day across devices.**

Kairo brings together activity from a Windows laptop and Android phone in one timeline and dashboard. The collectors and server are written in Rust and Kotlin; data is stored in SQLite and served on your private Tailscale network.

> Kairo (回路) means “circuit” in Japanese: a fitting name for the signals that flow between your devices.

## At a glance

| | |
|---|---|
| **Collectors** | Windows laptop agent and native Android companion |
| **Server** | Rust, Axum, SQLite in WAL mode |
| **Dashboard** | Server-rendered Maud, htmx, and local charts |
| **Network** | Private Tailscale access; loopback is the server default |
| **Storage** | Local SQLite database with encrypted Restic backup support |

## Privacy by design

Kairo is designed to keep personal activity on infrastructure you control. It does not record keystrokes, window titles, file contents, notification text, browser history, or audio. Optional ListenBrainz, GitHub, and Calendar connectors contact their respective services to import activity you choose to include.

| Source | Collected | Not collected |
|---|---|---|
| **Windows** | Foreground executable names, session timing, idle/lifecycle state, and system health samples | Keystrokes, window titles, file paths, or screen contents |
| **Android** | App usage summaries, screen state, package-level notification interruption counts, battery, and permitted Health Connect summaries | Notification contents, message text, or audio |
| **Connectors** | Music, coding, and calendar activity enabled in server configuration | Credentials are not stored in the repository |

Privacy controls let you hide an app name or omit that app from collection. Phone device tokens are stored using Android Keystore encryption; the server stores token hashes. Review [Android collector setup](docs/android-collector.md) before enabling permissions.

## What it does

- **Cross-device timeline:** laptop and phone sessions, screen state, system events, and connector activity.
- **Coverage explanations:** see when data was observed, pending, paused, or missing.
- **Health and rhythm views:** system signals, Health Connect summaries, and clearly labeled sleep estimates.
- **Focus and feed-stretch insights:** configurable calculations over collected events; these are indicators, not diagnoses.
- **Privacy controls:** per-app private or omit rules, plus a guarded history purge command.
- **Resilient syncing:** local queues on collectors, deduplication, and retryable uploads.
- **Backups:** WAL-safe SQLite snapshots, encrypted with Restic, with a restore-verification workflow.

## Architecture

```mermaid
flowchart LR
    W[Windows agent] -->|queued events| S[Kairo server]
    A[Android app] -->|queued events| S
    C[Optional connectors] -->|selected activity| S
    S --> D[(SQLite WAL database)]
    D --> E[Coverage and analytics]
    E --> U[Web dashboard and JSON API]
    D --> B[Encrypted Restic backups]
```

The server validates event metadata before storing it. Raw uploads and normalized timeline events are kept separately; coverage and rollups are derived data that can be rebuilt.

## Project layout

```text
crates/core/       Shared event types, validation, and logging
crates/server/     HTTP API, database, connectors, analytics, dashboard
crates/agent/      Windows collector and local upload queue
android/           Kotlin app, Room queue, WorkManager, Health Connect
extensions/        Optional browser domain hint
scripts/           Windows deployment and backup helpers
docs/              Setup, privacy, operations, and recovery guides
BACKLOG.md         Deferred work and future capabilities
DECISIONS.md       Architecture and deployment decisions
```

## Build and verify

### Rust workspace

Install the Rust stable toolchain and build/test the workspace:

```powershell
cargo test --workspace
cargo build --release --workspace
```

### Android app

Use JDK 17 and an Android SDK with the versions configured by the Gradle project:

```powershell
$env:JAVA_HOME = "<path-to-jdk-17>"
gradle -p android :app:testDebugUnitTest :app:assembleRelease
```

The release APK is written to `android/app/build/outputs/apk/release/app-release.apk`.

## Run locally

The server binds to loopback unless configured otherwise. Keep production access on your private tailnet; do not expose the dashboard directly to the public internet.

```powershell
# Run the server with a private env file and a local database.
cargo run -p telemetry-server -- --db-path .\telemetry.db serve

# Inspect coverage and create a consistent database snapshot.
cargo run -p telemetry-server -- --db-path .\telemetry.db coverage --explain
cargo run -p telemetry-server -- --db-path .\telemetry.db backup --out .\snapshot.db
cargo run -p telemetry-server -- --db-path .\snapshot.db verify
```

Device provisioning prints a bearer token once. Store it directly in the intended secure location; do not paste it into source files, issue trackers, or chat transcripts. See the [Windows deployment guide](docs/windows-agent.md) and [Android setup guide](docs/android-collector.md) for complete setup steps.

## Operations and current limitations

- The web dashboard is intended for a trusted private tailnet. Decide whether additional API authentication is needed if the tailnet is shared.
- Daily encrypted backups and weekly restore verification can be scheduled on Windows. A repository on the same drive protects against some database failures, but not loss of that drive; use a separate backup destination for disaster recovery.
- Raw high-frequency laptop samples are retained for 30 days by the guarded manual pruning command. Automatic pruning is not enabled.
- Sleep, focus, and correlation metrics are estimates based on device signals; use their assumptions and confidence as context.
- Linux server migration is planned and requires checking full-disk encryption, secret-file permissions, and an external-drive restore first.

## Documentation

- [Windows agent and server](docs/windows-agent.md)
- [Android collector](docs/android-collector.md)
- [Backup and restore](docs/backup-and-restore.md)
- [Architecture and deployment decisions](DECISIONS.md)
- [Backlog](BACKLOG.md)
