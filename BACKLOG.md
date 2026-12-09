# Backlog

Ideas and future phases intentionally deferred out of Phase 0 and Phase 1 so the foundation stays small and focused.

## Deferred Data Sources (Phase 7+)
- Steps from Galaxy A33 5G (via Samsung Health / Health Connect) and sleep as a rough inferred estimate from overnight screen-off periods (no smartwatch; heart rate / sleep stages / workouts dropped)
- GitHub activity
- Google Calendar
- Steam
- LeetCode and Codeforces

## Security, Privacy & Operations (Revisit Before Phase 3+)
- Implement raw-event retention job for high-frequency laptop samples (30 days raw, hourly/daily rollups + low-volume events kept forever; **do not enable deletion until the rollup job is built and tested**)
- Per-kind `metadata` schema/field allow-list validation so window titles or disallowed fields can never be stored accidentally
- Move the clock-skew `future_timestamp` flag out of `events.metadata` into its own column before Phase 3's metadata allow-list lands
- Replace the used-RAM-percentage slowdown trigger with a composite rule (CPU, low available memory, disk queue) for Phase 5's "why is this slow" view
- Dashboard authentication (revisit if the Tailscale tailnet is ever shared beyond your own devices)

## Future Views & Capabilities
- Correlation views (e.g., sleep vs. next-day screen time)
- Ask-your-data: natural-language questions converted to SQL by a local model
- Self-hosted scrobble server such as Koito (reusing configurable `LISTENBRAINZ_API_URL` instead of ListenBrainz as third-party relay)
- Headscale self-hosted fallback if Tailscale free tier changes
- Encrypted secondary backup target on Oracle Cloud Always Free VM
