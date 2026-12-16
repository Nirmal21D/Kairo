# Kairo — Future Plans

This is the consolidated roadmap for remaining development, usability work, platform support, and operations. It reflects the current personal, self-hosted project. Ideas are not commitments until they are prioritized in a phase.

## Product direction

- Keep the first supported product **personal and self-hosted**: one owner, one hub, and that owner’s devices.
- Make the setup feel guided, but do not hide network access, data collection, or backup choices from users.
- Keep credentials out of source control, installers, logs, screenshots, and support reports.
- Do not promise macOS or iPhone support until there is a maintainer and real hardware for testing.

## Phase 1 — Make self-hosted setup approachable

**Goal:** A nontechnical user can install Kairo without opening a terminal, editing config files, or copying long-lived tokens.

- [ ] Decide the first supported hub setup: install the server on a Windows computer, a Linux computer, or both.
- [x] Create a guided **Kairo Hub** setup flow (`scripts/setup-kairo.ps1`) that installs/starts the server, initializes `server.env` / owner password, and confirms the hub is healthy.
- [x] Detect whether Tailscale is available. Guide the user through its official install/sign-in flow and show a clear connected/not-connected state.
- [x] Do not ship shared or reusable Tailscale auth keys in Kairo installers. Keep the user’s Tailscale account authorization separate from Kairo device pairing.
- [x] Add **Add device** to the hub. Use a short-lived, single-use pairing code or QR code to enroll an Android phone or laptop agent without displaying a long-lived token.
- [x] Store issued device credentials directly in Android Keystore or a protected OS-specific file. Add device naming, last-seen status, and revoke controls.
- [x] Add a first-run Android wizard for server reachability, Tailscale status, Usage Access, Health Connect permissions, and privacy rules.
- [ ] Package the Windows agent with an installer and update/uninstall flow. Configure it to run in the logged-in user session, with visible pause/status controls and clear log locations.
- [ ] Add a unified setup/health screen that explains common failures in plain language: hub offline, Tailscale disconnected, pairing expired, permission missing, or upload pending.
- [x] Preserve local data when uninstalling unless the user explicitly chooses to delete it.
- [x] Define release builds, artifact checksums (`SHA256SUMS.txt`), and CI workflows (`.github/workflows/ci.yml`, `release.yml`); configure repository `ANDROID_KEYSTORE_*` secrets for signed public APKs.
- [ ] Create 2–3 dashboard screenshots and an optional short demo GIF using a synthetic demo database; do not publish real activity, device names, or private addresses.
- [ ] Add a concise repository description and relevant topics, then publish a stable release only after the installer, signing, update, and restore paths are ready.
- [ ] Keep setup instructions generic and scrubbed of personal addresses, usernames, local paths, and credentials.

### Self-hosted versus hosted decision

- [ ] Validate the guided self-hosted path with a nontechnical user before building a hosted product.
- [ ] If Kairo should work without users managing a server or Tailscale, scope a separate hosted option. This requires account authentication, per-user data isolation, TLS, export/deletion, backup and restore, retention, support, and a clear operating-cost/privacy model.
- [ ] Do not let unrelated people upload into the current personal database. The current data model and tailnet-only access are not a multi-tenant hosted service.

## Phase 2 — Move the hub to Linux safely

**Goal:** Run the server on the planned Omarchy/Arch Linux host after the data and recovery checks pass.

- [ ] Verify LUKS full-disk encryption before putting production data on the Linux host.
- [ ] Install the server as a restricted system service with a dedicated account and predictable data/config directories.
- [ ] Apply Linux ownership and permissions to server config, device token, database, and Restic password files.
- [ ] Create an encrypted Restic repository on a separate physical drive or other independent destination.
- [ ] Consider a secondary encrypted cloud backup destination (the backlog previously considered Oracle Cloud); compare reliability, cost, and recovery before choosing one.
- [ ] Perform a restore from that destination and run `telemetry-server verify` before migration.
- [ ] Document and rehearse migration, rollback, service restart, and database restore.
- [ ] Keep the Windows development setup available until the Linux hub passes the migration checklist.

## Phase 3 — Add Linux laptop collection

**Goal:** Reuse the current agent’s queue, event model, privacy rules, and uploader while implementing Linux-specific collection separately.

- [ ] Extract a clear platform interface for foreground app, idle/input state, lifecycle/power events, paths, and platform metrics.
- [ ] Keep shared event processing, SQLite queue, retry logic, and upload code platform-neutral.
- [ ] Start with Linux system metrics and lifecycle events using the portable parts of the agent.
- [ ] Add a user-session service for the desktop collector; it needs access to the active desktop session.
- [ ] Add foreground-app and idle detection with explicit support reporting for each compositor. Test Hyprland first on the planned Linux host, then choose additional targets such as Sway, GNOME, KDE, or X11.
- [ ] Treat Wayland active-window support as compositor-dependent. If unavailable, continue supported system metrics and tell the user what is missing.
- [ ] Add suspend/resume handling, log rotation, pause controls, privacy rules, and removal instructions.
- [ ] Start with one Linux package/distribution, then expand after repeatable install and update testing.
- [ ] Add Linux build and packaging jobs to CI and maintain a tested OS/desktop support matrix.
- [ ] Run release checks on supported systems and real devices, including sync recovery, upgrade/uninstall behavior, and a tested backup restore.

## Security, privacy, and operations

- [ ] Protect the dashboard, read APIs, and state-changing settings routes before sharing a tailnet or onboarding people outside the owner’s devices. The current router applies bearer-token checks to `/v1/ingest`; dashboard, read APIs, and settings routes do not yet have app-level authentication.
- [ ] Evaluate Tailscale Serve identity headers for self-hosted dashboard access. If adopted, bind the Kairo backend to localhost and block direct access so clients cannot spoof headers; check how user-owned versus tagged devices behave. Keep device bearer-token auth for ingestion.
- [ ] If Tailscale Serve is not a good fit, design a Kairo login/session flow. Keep this separate from device tokens and hosted multi-user authentication.
- [ ] Decide whether to automate rolling pruning. Today pruning is an operator-run guarded command; raw high-frequency samples are intended to be kept for 30 days.
- [ ] Add an off-device backup target. The current Windows Restic repository and password are both on C:, so that setup does not protect against drive loss.
- [ ] Keep a tested restore as a release/migration requirement, not just a backup job status.
- [ ] Add available-memory and disk-queue signals to improve slowdown attribution.
- [ ] Keep sleep/focus estimates and correlations labeled with their assumptions and confidence.
- [ ] Tune doomscroll package defaults and the 20-minute threshold against real A33 usage.

## Product capabilities to consider later

- [ ] Add sleep-versus-next-day-screen-time correlation views.
- [ ] Explore local-model “ask your data” with read-only, allow-listed queries and no cloud model by default.
- [ ] Add Steam activity.
- [ ] Add LeetCode and Codeforces activity.
- [ ] Evaluate Koito as a self-hosted music scrobble service, reusing the configurable ListenBrainz API URL where practical.
- [ ] Evaluate Headscale as a self-hosted network coordination alternative if Tailscale no longer fits.

## macOS and iPhone

**Out of scope for the current phase.** The project has no Mac or iPhone test device, and the Android collector is native Kotlin. Revisit only when someone can maintain the platform implementation and validate it on real hardware. Keep APIs and event schemas portable so a future contributor can add a separately tested client.

## Credential work intentionally deferred during development

The owner asked to leave tokens and environment settings unchanged while development continues. Do not perform these rotations or config edits unless the owner asks later:

- [ ] Rotate the Windows laptop device token and update its private agent token file.
- [ ] Rotate the Android phone device token and update it in the app’s protected settings.
- [ ] Reset the ListenBrainz token and update the server and music app.
- [ ] Verify the ListenBrainz contact value when the environment configuration is revisited.
- [ ] Recheck Linux secret-file permissions during the Linux migration.

## Suggested order

1. Validate the guided self-hosted setup with one nontechnical person; use their friction points to shape the hub wizard and pairing flow.
2. Finish a repeatable Windows + Android self-hosted release path.
3. Complete the Linux server migration and restore checks on the planned host.
4. Add Linux agent capabilities in layers and document compositor support.
5. Revisit hosted service, additional connectors, analytics, and Apple platforms only after the self-hosted path is dependable.
