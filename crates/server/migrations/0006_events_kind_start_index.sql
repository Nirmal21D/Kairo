-- Index (kind, start_utc_ms) so kind-filtered analytics (listens, sleep, steps, day insights) use range scans instead of full table scans.
CREATE INDEX IF NOT EXISTS idx_events_kind_start
    ON events (kind, start_utc_ms DESC);
