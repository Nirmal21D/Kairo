# Backlog

Living backlog for work that is still deferred. Implemented capabilities are recorded separately so this file stays useful as a roadmap.

The detailed, prioritized roadmap—including nontechnical setup, Linux support, operational work, and deferred credentials—is now in [future.md](future.md). Keep this file as the short feature backlog; update both when a roadmap item changes.

## Implemented
- Android usage, screen-state, battery, Health Connect step, and extended health-summary collection.
- GitHub and Calendar connectors, plus ListenBrainz music sync.
- Per-kind event metadata allow-list validation and a dedicated clock-skew flag.
- Hourly/daily rollups and a guarded manual pruning command for old `system_sample` rows. Pruning checks rollup coverage and requires a dry run or explicit confirmation.
- Coverage explanations, cross-signal analytics, sleep estimates with user overrides, and configurable doomscroll detection.
- Web and Android dashboard redesigns, including the web Bento views and Android Espresso theme.
- Owner session login / Tailscale Serve header auth protecting `/`, `/v1/*`, `/settings/*`, and `/sleep/*`.
- Opt-in secondary off-drive Restic backups (`RESTIC_SECONDARY_REPO`) and automated 24h `system_sample` pruning (`KAIRO_AUTO_PRUNE_DAYS`).
- QR / pairing-code enrollment (`KAIRO-XXXX-XXXX`, `telemetry-agent pair`, Android QR scanner), first-run Android Setup Wizard, `scripts/setup-kairo.ps1`, and GitHub Actions CI/Release workflows.

## Deferred Data Sources
- Steam
- LeetCode and Codeforces

## Security, Privacy & Operations
- Improve slowdown attribution with available-memory and disk-queue signals; the current collector records CPU, temperature, and memory thresholds.
- Review secret/config file permissions and rotate deployed tokens before treating production deployment as final.

## Future Views & Capabilities
- Correlation views (e.g., sleep vs. next-day screen time)
- Ask-your-data: natural-language questions converted to SQL by a local model
- Self-hosted scrobble server such as Koito (reusing configurable `LISTENBRAINZ_API_URL` instead of ListenBrainz as third-party relay)
- Headscale self-hosted fallback if Tailscale free tier changes
- Encrypted secondary backup target on Oracle Cloud Always Free VM
