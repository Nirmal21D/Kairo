# Personal Telemetry Hub

A **privacy-first, self-hosted personal telemetry and daily rhythm hub** built in Rust (`axum` + `sqlx` SQLite WAL + server-rendered `maud`/`htmx` + inline SVGs) with native **Windows** (`telemetry-agent`) and **Android** (`Personal Telemetry`) collectors synced strictly over **Tailscale**.

No third-party cloud telemetry, no browser history scraping, no keystroke loggers, and no `NotificationListenerService`.

---

## Architecture

```mermaid
flowchart LR
    subgraph Laptop["Windows Laptop (telemetry-agent)"]
        W32["Win32 Activity & System<br/>(GetLastInputInfo, WM_POWERBROADCAST,<br/>WM_ENDSESSION, sysinfo, ConsentStore)"]
        LQ["Local SQLite Queue<br/>(agent-buffer.db)"]
        W32 --> LQ
    end

    subgraph Phone["Android Phone (Galaxy A33 · Kotlin)"]
        US["UsageStatsManager + ScreenState<br/>(App Privacy Rules: Visible/Private/Omit)"]
        HC["Health Connect<br/>(Idempotent Daily Steps)"]
        RQ["Room DB Queue + Keystore AES-GCM<br/>(WorkManager Periodic + Boot/Open Sync)"]
        US --> RQ
        HC --> RQ
    end

    subgraph Hub["Telemetry Server (Rust Single Binary · Tailscale Only)"]
        ING["POST /v1/ingest<br/>(SHA-256 Bearer Token + Schema Allow-List)"]
        LB["ListenBrainz Poller<br/>(24h Overlap Dedup)"]
        DB[("SQLite WAL<br/>raw_events + events<br/>coverage + rollups")]
        AN["Derived Engines<br/>Coverage (--explain) · Sleep (Est.)<br/>Doomscroll · Cross-Signal Analytics"]
        UI["Web Dashboard (Maud + htmx + SVG)<br/>& JSON API (/v1/*)"]

        ING --> DB
        LB --> DB
        DB --> AN --> UI
    end

    LQ -->|"Tailnet HTTPS/HTTP"| ING
    RQ -->|"Tailnet HTTPS/HTTP"| ING
```

---

## Core Capabilities

### 1. Laptop Collector (`crates/agent`)
- **Foreground App Sessions (`app_focus`):** Executable basename only (`Code.exe`, `brave.exe`, never window titles or file paths), flushed in `60s` chunks linked by `session_id`.
- **Input & Idle Safety:** Active input seconds polled via Win32 `GetLastInputInfo` (zero keyboard/mouse hooks). Audio playback idle suppression is opt-in (`--suppress-idle-on-audio`, `false` by default) and capped (`--max-audio-idle-secs 1800`).
- **System Telemetry (`system_sample`):** CPU%, RAM, Disk I/O, GPU/CPU temp, network KB/s, disk free %, battery/AC state, audio active bool, guarded `mic_in_use` bool (`ConsentStore` timestamp > boot + live running executable verification), top 5 process names, and self-overhead (`~0.03%` CPU).
- **Clean Lifecycle Tracking:** Distinguishes sleep (`WM_POWERBROADCAST`), lock (`LockApp.exe`/`OpenInputDesktop`), shutdown/logoff (`WM_ENDSESSION`), pause files (`agent.pause`), and crash/unclean exits across reboots.
- **Privacy Controls:** Live-reloaded `ignore-apps.txt` supporting `private` (`"(private)"`) or `omit` modes.

### 2. Android Collector (`android/`)
- **On-Device Daily Companion:** Calm dark Material 3 UI (`Today` | `Privacy` | `Settings`) computing today's screen time, Top Apps, notification count, and local feed-stretch alerts completely offline.
- **Usage & Notification Counts:** Uses `UsageStatsManager` (`screen_session`, `screen_state`, `usage_checkpoint`) and `UsageEvents.Event.NOTIFICATION_INTERRUPTION` (`type = 12`) package counts only — **no `NotificationListenerService`**.
- **Steps & Battery:** Reads Health Connect daily step totals (`StepsCollector`) with idempotent snapshot updates (`300 → 510 → 480`) and battery/charging samples (`BatteryCollector`).
- **Security & Footprint:** Bearer token encrypted with **AndroidKeyStore AES-256-GCM**, `allowBackup="false"`, Tailscale IP/MagicDNS cleartext guardrails, tested Room `v1 → v2 → v3` migrations, and R8 release minification (**`3.03 MiB`** release APK).

### 3. Hub Server & Analytics (`crates/server`)
- **Strict Metadata Allow-List (`crates/core`):** Every pushed batch is validated before any database write (`device_lifecycle`, `app_focus`, `system_sample`, `screen_session`, `screen_state`, `usage_checkpoint`, `steps`, `notification_summary`, `battery_sample`, `listen`).
- **Coverage Engine (`coverage.rs`):** Explains every second of each day (`observed`, `device asleep/off` / phone `standby`, `paused`, `agent not running`, `pending`, `missing`) via `/v1/coverage` and `telemetry-server coverage --explain`.
- **Inferred Overnight Sleep (`sleep.rs`):** Estimates sleep stretches (`>= 3h`) where phone screen-off overlaps zero >60s phone or laptop activity (`GET /v1/sleep`).
- **Doomscroll Watch (`doomscroll.rs`):** Flags continuous feed-app stretches (`>= 20m` configurable in web Settings or CLI; `<= 60s` bounce tolerance) with same-origin CSRF protection on `POST /settings/doomscroll` (`GET /v1/doomscroll`).
- **Cross-Signal Analytics (`analytics.rs`):** Computes deep focus blocks (`>= 25m`), active laptop input ratio, phone pickups/alert rate, Music × Dev overlap, late-night (`22:00–02:00`) screen load vs sleep patterns, and 14-day personal baselines (`GET /v1/analytics`).
- **Oura-Style Dashboard:** Single-binary server-rendered **Maud + htmx + inline SVGs** (`Overview` daily narrative, 7-day trend sparklines, 24h Rest/Laptop/Phone/Music SVG swimlane, focus donut ring; `Timeline` htmx stream; `Health & Sync` 24h CPU & coverage; `Settings`).

---

## Measured Footprint (Windows + Galaxy A33)

| Component | Measured Metric |
| :--- | :--- |
| **Laptop Agent (`telemetry-agent`)** | **0.029% avg CPU** (`0.17%` max), **14.5 MB avg RAM** (`31.0 MB` max) over a full 19.5h day (`3,618` samples) |
| **Android Release APK (`app-release.apk`)** | **3.03 MiB** (`3,180,054` bytes) with R8 & resource shrinking enabled |
| **Web Dashboard (`100.75.204.81:8080`)** | **~205–253 ms** SSR latency per view (`Overview`, `Timeline`, `Health`, `Settings`) on Tailnet |

---

## Repository Layout

```text
.
├── crates/
│   ├── core/          # Shared event structs, strict allow-list validation, rotating file logger
│   ├── server/        # Axum API, SQLite WAL migrations, ListenBrainz, coverage/sleep/doomscroll/analytics, Maud UI
│   └── agent/         # Windows telemetry agent (Win32 FFI, store-and-forward SQLite queue, uploader)
├── android/           # Native Kotlin Jetpack Compose collector app (Room, WorkManager, Health Connect, R8)
├── scripts/           # Windows update/deploy & WAL-safe restic backup/verify PowerShell scripts
├── docs/              # Windows agent, Android collector, and backup/restore operational guides
├── DECISIONS.md       # Living architecture decision log & pre-deployment hardening checklist
└── BACKLOG.md         # Phased implementation roadmap
```

---

## Quick Start & Common Commands

### Server & Device Setup
```bash
# Run tests across the Rust workspace
cargo test --workspace

# Provision devices (prints plaintext pth_... bearer token once; only SHA-256 hash is stored)
cargo run -p telemetry-server -- --db-path ./telemetry.db device add g15-windows --kind laptop
cargo run -p telemetry-server -- --db-path ./telemetry.db device add a33-phone --kind phone

# Run server bound to your Tailscale IP
telemetry-server --env-file server.env serve
```

### Server Maintenance CLI
```bash
# Explain coverage gaps interval-by-interval
telemetry-server --db-path telemetry.db coverage --explain --device a33-phone

# Inspect or update doomscroll thresholds
telemetry-server --db-path telemetry.db doomscroll get
telemetry-server --db-path telemetry.db doomscroll set --threshold-mins 25

# Redact or delete all history for a specific executable
telemetry-server --db-path telemetry.db purge-app KeePassXC.exe --dry-run

# Create & verify a WAL-safe SQLite snapshot
telemetry-server --db-path telemetry.db backup --out ./snapshot.db
telemetry-server --db-path ./snapshot.db verify
```

### Android Tests & Release Build
```powershell
$env:JAVA_HOME = "$env:LOCALAPPDATA\Programs\temurin-17"
cd android
gradle :app:testDebugUnitTest :app:assembleRelease
```

---

## Detailed Documentation
- [`DECISIONS.md`](DECISIONS.md) — Confirmed architecture, privacy rules, and before-deployment security checklist
- [`docs/windows-agent.md`](docs/windows-agent.md) — Windows Task Scheduler setup, stop/pause files, and ignore lists
- [`docs/android-collector.md`](docs/android-collector.md) — Permissions, One UI background settings, Health Connect, and Keystore security
- [`docs/backup-and-restore.md`](docs/backup-and-restore.md) — Encrypted `restic` + `VACUUM INTO` backup and restore verification workflow
