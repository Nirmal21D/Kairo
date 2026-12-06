# Project Decisions (Living Source of Truth)

This file replaces the static planning PDFs as the living record of architectural and operational decisions.

## Confirmed Environment & Devices
- **Server host (target):** Dell Inspiron 3542 running Omarchy (Arch Linux + Hyprland), `systemd` service, full-disk encryption (LUKS) verified before production data.
- **Development host:** G15 laptop running Windows 11 (`x86_64-pc-windows-msvc` + `cargo-zigbuild` to cross-compile `x86_64-unknown-linux-musl` for the Inspiron).
- **Phone:** Android (Samsung Galaxy A33 5G).
- **Host migration rule:** Keep building and testing on the **G15** until the hub is complete and working properly, then migrate `telemetry-server` to the **Inspiron 3542** (LUKS check + external-drive `restic` backups first).

## Confirmed Architecture & Data Model
- **Language & stack:** Rust Cargo workspace (`telemetry-core`, `telemetry-server`, `telemetry-agent`), `axum` on `tokio`, SQLite in WAL mode via `sqlx`, `reqwest` (`rustls`), `maud` + locally vendored `htmx`.
- **Networking:** Tailscale only; server binds to `TELEMETRY_BIND` (Tailscale IP in production, loopback by default—never `0.0.0.0`).
- **Event store & deduplication:**
  - Separate `raw_events` (1 row per uploaded event or pulled item) and `events` (normalized timeline facts).
  - Millisecond Unix timestamps (`*_utc_ms`) across all tables, paired with `tz_offset_secs`.
  - Pushed dedup key: `(device_id, epoch, seq)` so reinstalled agents with a fresh `epoch` do not collide on `seq = 1`.
  - Pulled dedup key: `(source, external_id)`.
  - Lifecycle vocabulary in `events` (`kind = 'device_lifecycle'`): `boot`, `shutdown`, `suspend`, `resume`, `agent_start`, `agent_stop`.
  - `coverage` is a derived cache rebuildable from `events`.
- **Device tokens:** Random 256-bit `pth_...` bearer tokens printed once to stdout via `clap` CLI (`device add/list/revoke`) and stored only as SHA-256 hashes.
- **Backups:** Always snapshot live WAL SQLite via `telemetry-server backup --out <path>` (`VACUUM INTO`), encrypt/store with `restic`, and test restores with `telemetry-server verify`.
- **Music connector (Phase 2):** ListenBrainz (`LISTENBRAINZ_USER` and required `LISTENBRAINZ_TOKEN` via env only; optional `LISTENBRAINZ_CONTACT` for descriptive `User-Agent`), configurable `LISTENBRAINZ_API_URL`, configurable default `tz_offset_secs` (`19800` IST), paginated backward catch-up with 24-hour overlap, `GET /v1/connectors` health visibility, and hard exponential backoff (`>= 30m`) on non-JSON/HTML challenge responses.

## Confirmed Phase 3–4 Operational Decisions
- **Inspiron agent:** Inspiron 3542 does **not** run the laptop agent for now (G15 only; can be added later without schema changes).
- **Retention policy:** Keep raw high-frequency laptop samples (e.g., 5-second CPU/process readings) for **30 days**; keep hourly/daily rollups and low-volume events (app sessions, listens, lifecycle events) indefinitely. **Do not enable any deletion job until the rollup job is built and tested.**
- **Windows laptop agent execution (Phase 3):** Run via **Windows Task Scheduler (`At log on` in the user session)** compiled with `#![windows_subsystem = "windows"]` (not a Session 0 Windows Service, so active foreground app and idle time are readable with no console window). Disable Task Scheduler's default "stop on battery" and "3-day execution limit" settings, enable "restart on failure", and write agent logs to a file. (Expected limitation: only collects while logged into Windows.)
- **Phase 4 phone collector:** **Custom Kotlin collector** (`UsageStatsManager` screen time first, Health Connect steps later). No ActivityWatch.

## Open Decisions
- **Phase 5 dashboard direction:** Keep server-rendered **Maud + htmx** (current hard constraint) vs. relaxing that constraint to build a static React frontend over the JSON API (decide before Phase 5).
- **Phase 5 doomscroll tracker:** Which apps count as doomscrolling and the session-length threshold.

## Confirmed Future Scope (No Smartwatch / No Extra Cost)
- **Steps & sleep (Phase 7+):** No wearable/band. Steps come from the Galaxy A33 5G phone sensor via Samsung Health / Health Connect (noting it undercounts when the phone sits on a desk). Sleep is a rough inferred estimate from overnight screen-off/no-unlock stretches, explicitly labeled as an estimate. Heart rate, sleep stages, and workout tracking are dropped.
