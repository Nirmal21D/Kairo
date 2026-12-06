-- Phase 3 pre-hardening (non-destructive):
-- 1. Move clock-skew flag out of events.metadata into its own column so metadata
--    strictly holds allow-listed per-kind fields.
-- 2. Add event_rollups for hourly/daily summaries before any retention deletion job exists.

ALTER TABLE events
    ADD COLUMN clock_skew_flagged INTEGER NOT NULL DEFAULT 0 CHECK (clock_skew_flagged IN (0, 1));

UPDATE events
SET clock_skew_flagged = 1,
    metadata = json_remove(metadata, '$._flags')
WHERE json_type(metadata, '$._flags') = 'array';

CREATE TABLE event_rollups (
    bucket_start_utc_ms INTEGER NOT NULL,
    granularity         TEXT NOT NULL CHECK (granularity IN ('hour', 'day')),
    device_id           TEXT NOT NULL DEFAULT '',
    source              TEXT NOT NULL,
    kind                TEXT NOT NULL,
    subject             TEXT NOT NULL DEFAULT '',
    event_count         INTEGER NOT NULL DEFAULT 0 CHECK (event_count >= 0),
    total_duration_ms   INTEGER NOT NULL DEFAULT 0 CHECK (total_duration_ms >= 0),
    avg_value           REAL,
    min_value           REAL,
    max_value           REAL,
    updated_at_utc_ms   INTEGER NOT NULL,
    PRIMARY KEY (bucket_start_utc_ms, granularity, device_id, source, kind, subject)
);

CREATE INDEX idx_event_rollups_lookup
    ON event_rollups (granularity, bucket_start_utc_ms DESC, source, kind);
