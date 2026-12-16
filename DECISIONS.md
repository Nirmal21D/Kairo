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
- **Retention policy:** Keep raw high-frequency laptop samples (e.g., 15-second CPU/process readings) for **30 days**; keep hourly/daily rollups and low-volume events (app sessions, listens, lifecycle events) indefinitely. The server supports both the guarded manual `prune` command and opt-in 24h automated pruning via `KAIRO_AUTO_PRUNE_DAYS` (set to `30` by `scripts/setup-kairo.ps1`).
- **Windows laptop agent execution (Phase 3):** Run via **Windows Task Scheduler (`At log on` in the user session)** compiled with `#![windows_subsystem = "windows"]` (not a Session 0 Windows Service, so active foreground app and idle time are readable with no console window). Disable Task Scheduler's default "stop on battery" and "3-day execution limit" settings, enable "restart on failure", and write agent logs to a file. (Expected limitation: only collects while logged into Windows.)
- **Phone collector (implemented):** **Custom Kotlin collector** for Samsung Galaxy A33 5G (Android 16 / One UI), using `UsageStatsManager` for screen/app time and Health Connect for steps and optional health summaries (with background-read permission + rationale declaration).
  - **Phone event schema:** `screen_session` (per-app foreground usage, no `kind_detail`), separate `screen_state` (`screen_on`/`screen_off`/`unlocked`/`locked`), `usage_checkpoint` (`[last_cursor, now]` per successful query run, zero content), and `steps`.
  - **Phone coverage & gaps:** `"observed"` = `usage_checkpoint`-covered time (and active `screen_session`s); `screen_off` -> `screen_on` is `"standby/off"` (stored in `asleep_secs`); `agent_stop:paused` -> `agent_start:resumed` is `"paused"`; `boot` without `shutdown` is treated as normal reboot/standby (not a crash); trailing intervals `<= 12h` (`PHONE_PENDING_SYNC_THRESHOLD_MS`) are `"pending"`, and longer uncovered intervals (e.g. UsageStats permission revoked or >12h without checkpoint) are `"missing"`. Sync at least daily and on app open; warn if last successful sync is `> 12h` old.
  - **Doomscroll derivation:** Server-side (`GET /v1/doomscroll`), editable starter feed-app package list and `20m` default threshold (`DOOMSCROLL_PACKAGES`, `DOOMSCROLL_THRESHOLD_MINS`).
  - **Android privacy, secrets & networking:** First-run "review installed apps" screen defaulting banking/UPI/health/messaging apps to private (`"(private)"` or `omit`); QR (`CAMERA` permission via `zxing-android-embedded`) / pairing-code (`KAIRO-XXXX-XXXX`) enrollment or manual entry of Tailscale URL & token into Android Keystore (`AES/GCM`) encrypted storage (nothing in repo/APK); cleartext permitted only for build-time Tailscale IP + in-app OkHttp tailnet host check (`100.64.0.0/10` / `.ts.net`).
  - **G15 Android build rule:** Leave global Oracle Java 8 untouched; use Android Studio JBR or a local Temurin JDK 17/21 zip via `JAVA_HOME` scoped to Gradle only.

## Current Decisions & Open Tuning
- **Dashboard implementation:** Keep server-rendered **Maud + htmx + locally bundled uPlot/SVG** inside the Rust server binary. The current web dashboard has Overview, Timeline, Health, and Settings views with a Bento layout; the Android Compose app has Today, Privacy, and Settings with a light/dark Espresso palette. Continue to deploy privately on the tailnet.
- **Doomscroll tuning:** The package list and threshold are configurable; defaults remain a starter list and `20` minutes. Tune them against actual Galaxy A33 data.
- **Analytics interpretation:** Sleep and activity correlations are estimates derived from device events. Keep their confidence and assumptions visible in the product.

## Confirmed Scope (No Smartwatch / No Extra Cost)
- No wearable/band. Steps and optional health summaries come from Health Connect on the Galaxy A33 5G; step counts can undercount when the phone is left on a desk. Sleep is a rough estimate inferred from overnight device events and remains explicitly labeled as an estimate. Heart rate and sleep-stage tracking are out of scope.

## Before Deployment Checklist
Complete these hardening steps before treating the server/agent deployment as final (and again when migrating from G15 to the Inspiron 3542):
- [x] **Windows encrypted backup:** Configured `%LOCALAPPDATA%\PersonalTelemetryHub\restic-repo`; the manual snapshot, repository check, restore, and `telemetry-server verify` passed. Daily backup and weekly verification tasks are enabled. The repo and password are both on C:, so off-device recovery remains open.
- [ ] **Rotate `g15-windows` token offline:** Run `telemetry-server --db-path "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry.db" device rotate g15-windows` locally, write it directly to `agent-token` (do not paste the plaintext token into chat/terminals stored in transcripts), and restart `PersonalTelemetryHubAgent`.
- [ ] **Rotate `a33-phone` token offline:** Run `telemetry-server --db-path "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry.db" device rotate a33-phone` locally and paste the new token into the Android app's Settings screen (`Edit connection`) — stored only in Android Keystore `AES/GCM` encrypted preferences, never in repo/logs.
- [ ] **Reset ListenBrainz token & update Metrolist:** Generate a fresh user token on `listenbrainz.org/settings/`, update `LISTENBRAINZ_TOKEN` in `%LOCALAPPDATA%\PersonalTelemetryHub\server.env` (or `/etc/telemetry-hub/server.env` on Inspiron) and restart `telemetry-server`, and update the token in Metrolist on your phone.
- [ ] **Verify real contact in `LISTENBRAINZ_CONTACT`:** Confirm `LISTENBRAINZ_CONTACT` holds a real reachable email address or repository URL for the `User-Agent` header.
- [ ] **Review file permissions on all secret/config files:**
  - [x] Windows: inheritance is disabled on `%LOCALAPPDATA%\PersonalTelemetryHub\` and access is limited to your account, SYSTEM, and Administrators; the database, `-wal`, and `-shm` inherit that ACL. `server.env`, `agent-token`, `backup.env`, and `restic-password` are individually restricted to your account.
  - Linux (Inspiron migration): verify `chmod 600` owned by the dedicated service user on server env/token/restic password files, confirm LUKS full-disk encryption is active, and verify an external-drive `restic` restore + `telemetry-server verify`.
