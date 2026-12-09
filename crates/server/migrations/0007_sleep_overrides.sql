-- User confirmations/rejections ("Were you asleep? Yes / No") and optional custom
-- start/end bounds stored separately from immutable raw_events / events.
CREATE TABLE IF NOT EXISTS sleep_overrides (
    block_key           TEXT PRIMARY KEY,
    decision            TEXT NOT NULL CHECK (decision IN ('confirmed', 'rejected')),
    custom_start_utc_ms INTEGER,
    custom_end_utc_ms   INTEGER,
    updated_at_utc_ms   INTEGER NOT NULL
);
