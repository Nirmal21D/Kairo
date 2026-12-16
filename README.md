<p align="center">
  <img src="android/app/src/main/res/drawable-nodpi/kairo_icon_preview.png" alt="Kairo logo: 回路 inside a circuit ring" width="156">
</p>

<h1 align="center">Kairo</h1>

<p align="center"><strong>Your day, connected across the devices you own.</strong><br>
A private, self-hosted activity hub for Android and Windows, built to grow to Linux.</p>

<p align="center">
  <sub>回路 (kairo) · “circuit” · signals from your devices, brought together in one place</sub>
</p>

---

## At a glance

| **Collect** | **Understand** | **Keep control** |
|:---:|:---:|:---:|
| Android + Windows | Timeline, coverage, health, focus | Local database + encrypted backups |

Kairo collects selected device activity, stores it in a SQLite database you control, and presents it in a web dashboard. The project includes a Rust server, a Windows laptop agent, and a native Android app.

**Name note:** Kairo is the product name. The command and crate are still named `telemetry-server`, and examples use `telemetry.db`; those technical identifiers remain stable for existing scripts and installations.

> **Current setup:** Kairo runs on a Windows host over Tailscale with owner authentication, a one-command Windows bootstrapper ([`scripts/setup-kairo.ps1`](scripts/setup-kairo.ps1)), and QR / pairing-code enrollment for phones and laptops. Linux server support is planned next in [future.md](future.md).
>
> **Transparency note:** Kairo was designed, built, and iterated with AI coding assistance.

## How Kairo fits together

```mermaid
flowchart LR
  subgraph Devices[Your devices]
    PC[Windows agent] --> PQ[Local upload queue]
    Phone[Android app] --> AQ[Encrypted local queue]
  end
  subgraph Hub[Your private Kairo hub]
    API[Rust server and API] --> DB[(SQLite database)]
    DB --> Analytics[Coverage and analytics]
    Analytics --> Dashboard[Web dashboard]
    Connectors[Optional connectors] --> DB
    DB --> Backup[Encrypted Restic backup]
  end
  PQ -->|Tailscale| API
  AQ -->|Tailscale| API
```

Collectors queue events locally (`(epoch, seq)` monotonic IDs) and retry uploads when the hub is reachable. The server validates incoming event metadata against a strict allow-list, stores raw uploads separately from normalized timeline events, and derives sleep, coverage, cross-signal analytics, and rollups retroactively.

### Key engineering choices
- **Immutable events + server-side derivation:** Keeping raw events untouched lets Kairo evolve heuristics (sleep-gap bridging, idle-screen confirmation overrides, asleep-listen tagging) and recompute history cleanly.
- **Idempotent `(epoch, seq)` ingestion:** Retries never duplicate rows, app reinstalls mint a fresh `epoch`, and quarantined `400` payloads never block valid batches.
- **Self-hosted UI in one binary:** `htmx` and `uPlot` are vendored into the Rust server (`include_str!`), so the Tailscale dashboard works offline with zero external CDNs.
- **WAL snapshots & `VACUUM` on purge:** Scheduled backups copy a WAL-safe SQLite snapshot before Restic encryption, and `purge-app --yes` runs `PRAGMA wal_checkpoint(TRUNCATE)` + `VACUUM` so redacted strings do not linger in freed pages.

## What you can do with it

| View | What it shows |
|---|---|
| **Overview** | Daily activity, trends, focus blocks, app breakdowns, and device coverage |
| **Timeline** | A chronological stream of events from connected devices and optional services |
| **Health** | Collection status, system signals, coverage gaps, and health summaries you permit |
| **Settings** | Doomscroll rules, thresholds, and dashboard controls |

The Android app has **Today**, **Privacy**, and **Settings** screens. It can collect usage summaries, screen state, battery, Health Connect steps, and optional health summaries. The Windows agent records foreground executable names, active/idle sessions, lifecycle events, and selected system metrics. Optional ListenBrainz, GitHub, Calendar, and browser-domain integrations add activity only when configured.

## Screenshots

### Web Dashboard (Charcoal, Off-White & Electric Blue)

| Daily Overview (Bento Grid) | System & Sync Health (`uPlot` CPU/GPU) |
|:---:|:---:|
| ![Web Daily Overview](docs/screenshots/web-overview.png) | ![Web System & Sync Health](docs/screenshots/web-health.png) |
| **Timeline & Events** | **Settings & API Endpoints** |
| ![Web Timeline & Events](docs/screenshots/web-timeline.png) | ![Web Settings & Devices](docs/screenshots/web-settings.png) |

### Android App (Warm Espresso & Tangerine)

<p align="center">
  <img src="docs/screenshots/android-today-ring.jpg" alt="Android Screen Time Ring" width="210">&nbsp;
  <img src="docs/screenshots/android-today-activity.jpg" alt="Android Hourly Activity & Top Apps" width="210">&nbsp;
  <img src="docs/screenshots/android-privacy.jpg" alt="Android Privacy Shield" width="210">&nbsp;
  <img src="docs/screenshots/android-settings.jpg" alt="Android Settings & Health Connect" width="210">
</p>

## Privacy model

Kairo is built for personal data, so collection is narrow and visible.

| Data | Collected | Kairo does not collect |
|---|---|---|
| **Windows activity** | Foreground executable name and session timing | Keystrokes, window titles, file contents, file paths, or screen images |
| **Android activity** | App usage summaries, screen state, and package-level notification interruption counts | Notification text, message contents, or screenshots |
| **Health and system** | Battery, system health samples, and Health Connect data you grant | Audio recordings or health data without permission |
| **Optional browser hint** | Active tab hostname when you install and enable the extension | URL paths, query strings, or incognito tabs |

The laptop agent can record **audio-active and microphone-in-use status flags**; it never records audio. Per-app privacy rules can replace an app name with “private” or omit that app. Phone credentials are encrypted with Android Keystore; the server stores device-token hashes. Optional service connectors contact the services you configure to import their data.

### How to verify these claims

These links point to the implementation and focused tests behind the privacy summary. They make the behavior inspectable; they are not a formal proof that every build or platform behaves identically.

| Claim | Code and evidence |
|---|---|
| Windows foreground tracking stores an executable name, not a window title; the shared schema rejects title/path fields | [`platform.rs`](crates/agent/src/platform.rs#L834) · [`metadata_allowlist_rejects_window_titles_paths_and_unknown_kinds`](crates/core/src/lib.rs#L781) |
| Audio and microphone state are boolean metadata; the agent does not record audio | [`sampler.rs`](crates/agent/src/sampler.rs#L689) · [`audio_idle_suppression_is_opt_in_and_capped_while_mic_guards_call`](crates/agent/src/sampler.rs#L1461) |
| Android notification events become package/count summaries, not notification content | [`UsageEventReducer.kt`](android/app/src/main/java/com/personaltelemetry/collector/usage/UsageEventReducer.kt#L281) · [`UsageReducerAndPrivacyTest.kt`](android/app/src/test/java/com/personaltelemetry/collector/UsageReducerAndPrivacyTest.kt#L174) |
| Phone tokens are encrypted with Android Keystore; server device tokens are stored as hashes | [`SettingsStore.kt`](android/app/src/main/java/com/personaltelemetry/collector/data/SettingsStore.kt#L22) · [`devices.rs`](crates/server/src/devices.rs#L75) |

## Setup today

Kairo is still in development. The current setup is aimed at the project owner and requires a server host, Tailscale on the devices, and manual device configuration. It is not yet a one-click setup for nontechnical users.

```mermaid
flowchart TD
  Host[Choose a computer to run the Kairo server] --> Net[Install and sign in to Tailscale]
  Net --> Server[Configure and start the server]
  Server --> Laptop[Install and configure the Windows agent]
  Server --> Phone[Install Kairo APK, connect to Tailscale, grant permissions]
  Laptop --> Check[Check sync and coverage in Kairo]
  Phone --> Check
```

Use the detailed guides for the current workflow:

- [Windows server and laptop agent](docs/windows-agent.md)
- [Android collector](docs/android-collector.md)
- [Backup and restore](docs/backup-and-restore.md)

For development builds, see [Build from source](#build-from-source). Don’t put device tokens or service credentials in source files, screenshots, issues, or chat transcripts.

## Platform status

| Platform | Status | Notes |
|---|---|---|
| **Windows laptop agent** | Implemented | Runs in the logged-in user session to observe foreground activity |
| **Android app** | Implemented | Native Kotlin app; permissions and Health Connect access are user-controlled |
| **Linux server** | Planned next | First test target is an Omarchy/Arch Linux host; migration checks remain |
| **Linux laptop agent** | Future work | System metrics are reusable; desktop activity needs Linux-specific support |
| **macOS and iPhone** | Not planned for the current phase | No test hardware is available; future work would need a maintainer and real-device validation |

Linux support has two distinct parts: running the server and collecting desktop activity. The server is the simpler first step. Active-window tracking on Linux desktops—especially Wayland—needs per-compositor support, so Kairo should report exactly which collection features work on each tested desktop.

| **Working today** | **Next up** | **Later, if it proves useful** |
|---|---|---|
| Windows + Android collection, owner auth, QR pairing, Windows bootstrapper, CI/release workflows | Linux server packaging, optional off-drive/cloud backup setup | Linux desktop agent, hosted option, new integrations and local-model analytics |

## Build from source

### Rust server and Windows agent

Install the Rust stable toolchain, then run from the repository root:

```powershell
cargo build --release --workspace
cargo test --workspace
```

### Android app

Use JDK 17 and an Android SDK configured for this project:

```powershell
$env:JAVA_HOME = "<path-to-jdk-17>"
gradle -p android :app:assembleRelease
```

The release APK is created at `android/app/build/outputs/apk/release/app-release.apk`. This development build is not a public distribution channel; a stable signing and update process is still needed for broader use.

### Run the server locally

The server binds to loopback by default. Keep a deployed dashboard on a trusted private network; do not expose it directly to the public internet.

```powershell
cargo run -p telemetry-server -- --db-path .\telemetry.db serve
cargo run -p telemetry-server -- --db-path .\telemetry.db coverage --explain
cargo run -p telemetry-server -- --db-path .\telemetry.db backup --out .\snapshot.db
cargo run -p telemetry-server -- --db-path .\snapshot.db verify
```

Provisioning a device prints its bearer token once. Store it directly in the intended secure location. Never commit it or paste it into logs or transcripts.

## What is done

- **Web dashboard (Charcoal, Off-White & Electric Blue):** 12-column Bento Grid with `15s` smart HTMX auto-refresh (pauses while typing or inspecting drawers), custom-tooltip **24-Hour Rhythm** swimlane, **Total Screen & Focus**, **Device Split**, **Top Used Apps** (`Laptop | Phone | Domains`), **Cross-Signal Patterns & 14-Day Baselines**, and an interactive **uPlot** dual CPU + GPU chart.
- **Dashboard & API security:** Salted owner password login (`telemetry-server set-password`, `HttpOnly` HMAC `kairo_session` cookie) and opt-in loopback-enforced `KAIRO_TRUST_TAILSCALE_SERVE=true` header auth protecting `/`, `/v1/*`, `/settings/*`, and `/sleep/*`, alongside per-device SHA-256 bearer tokens on `/v1/ingest`.
- **QR & pairing-code enrollment:** 10-minute single-use `KAIRO-XXXX-XXXX` codes + inline SVG QR (`POST /devices/pair/start` -> rate-limited `POST /v1/pair/claim`), `telemetry-agent pair` CLI, Android **Scan QR / Claim Code** in Settings, and a 4-step Android first-run Setup Wizard.
- **Android app (Warm Espresso & Tangerine):** Adaptive Light/Dark Material 3 Compose app with **Hero Screen Time Ring**, **Hourly Activity Bar Chart**, `UsageStatsManager` + broadcast screen reconciliation, `ApplicationInfo.category`, device context flags, Health Connect (steps, distance, calories, exercise, sleep), Room queue, and `WorkManager` sync.
- **Windows laptop agent & bootstrapper:** Foreground `.exe` tracking, active input/idle/power detection, dynamic NVIDIA NVML GPU stats, WASAPI per-app audio attribution, optional MV3 browser-domain extension (`127.0.0.1:47821`), and unified [`scripts/setup-kairo.ps1`](scripts/setup-kairo.ps1) installer.
- **Pull connectors, durability & CI/CD:** Optional ListenBrainz, GitHub (`code_activity`), and Google Calendar ICS (`calendar_block`) pollers; opt-in `KAIRO_AUTO_PRUNE_DAYS` rolling pruning; Restic WAL-snapshot backups with optional `RESTIC_SECONDARY_REPO` off-drive mirror + Health & Sync status pills; and GitHub Actions CI + `v*` tag release workflows (`.github/workflows/`).

## What we lack & current limits

- **Platform gaps:** Linux server packaging (`systemd` units), Linux Wayland/X11 desktop collector, and macOS/iOS clients are not yet implemented.
- **Default off-drive & release signing config:** `RESTIC_SECONDARY_REPO` is opt-in (configure an external drive or `rclone:` target in `backup.env` to protect against `C:` drive loss), and release APK signing in CI requires setting `ANDROID_KEYSTORE_*` repository secrets.

## What we are planning

1. **Near term:** Linux server packaging (`systemd` units + migration verification) and Wayland/X11 desktop activity research.
2. **Medium term:** Linux desktop collector and richer cross-signal modeling.
3. **Long term:** Local-only summary insights and optional self-hosted/multi-user polish.

See [future.md](future.md) for the full prioritized roadmap.

## Data durability and current limits

- The Windows backup uses a WAL-safe SQLite snapshot, Restic encryption, and a tested restore. Add `RESTIC_SECONDARY_REPO` in `backup.env` to mirror backups off `C:` onto an external drive or remote target.
- High-frequency `system_sample` pruning is available both manually (`telemetry-server prune --yes`) and automatically via `KAIRO_AUTO_PRUNE_DAYS` (set to `30` by `scripts/setup-kairo.ps1`).
- Sleep and focus measures are estimates inferred from device events, not medical or diagnostic data.
- Configure an owner password (`telemetry-server set-password`) or `KAIRO_TRUST_TAILSCALE_SERVE=true` before exposing the hub on a shared tailnet; `/v1/ingest` always requires a per-device bearer token.
- The planned Linux migration needs full-disk encryption, restricted file permissions, and a tested external-drive restore before it holds production data.

## Project map

```text
crates/core/       Shared event types, validation, and logging
crates/server/     API, SQLite database, connectors, analytics, dashboard
crates/agent/      Windows collector and local upload queue
android/           Kotlin app, Room queue, WorkManager, Health Connect
extensions/        Optional browser domain hint
scripts/           Windows deployment and backup helpers
docs/              Setup, privacy, operations, recovery guides
future.md          Prioritized product, platform, and operations roadmap
DECISIONS.md       Architecture and deployment decisions
```

## Roadmap and documentation

- [Future plans and remaining work](future.md)
- [Architecture decisions and deployment checklist](DECISIONS.md)
- [Current deferred backlog](BACKLOG.md)
- [Windows guide](docs/windows-agent.md) · [Android guide](docs/android-collector.md) · [Backup guide](docs/backup-and-restore.md)
