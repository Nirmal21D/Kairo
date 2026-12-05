-- Phase 1 initial schema for Personal Telemetry Hub.
-- All timestamps (*_utc_ms) are integer Unix timestamps in milliseconds UTC.
-- Note: SQLite connection PRAGMAs (journal_mode = WAL, foreign_keys = ON,
-- synchronous = NORMAL, busy_timeout) are configured on SqliteConnectOptions
-- when opening the pool because journal_mode cannot be changed inside a migration txn.

-- 1. Registered devices allowed to push events, with revocable hashed tokens.
CREATE TABLE devices (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL UNIQUE,
    kind              TEXT NOT NULL CHECK (kind IN ('laptop', 'phone', 'server', 'other')),
    token_hash        TEXT NOT NULL UNIQUE,
    token_prefix      TEXT NOT NULL,
    last_epoch        TEXT,
    last_seq          INTEGER NOT NULL DEFAULT 0,
    last_seen_utc_ms  INTEGER,
    revoked_at_utc_ms INTEGER,
    created_at_utc_ms INTEGER NOT NULL
);

-- 2. Raw append-only archive: one row per individual event in an uploaded batch
--    or per item from a pull connector. Preserves original JSON for re-derivation.
CREATE TABLE raw_events (
    id                 TEXT PRIMARY KEY,
    device_id          TEXT REFERENCES devices(id),
    epoch              TEXT,
    seq                INTEGER,
    source             TEXT NOT NULL,
    external_id        TEXT,
    received_at_utc_ms INTEGER NOT NULL,
    payload            TEXT NOT NULL CHECK (json_valid(payload)),
    CHECK (
        (device_id IS NOT NULL AND epoch IS NOT NULL AND seq IS NOT NULL)
        OR external_id IS NOT NULL
    )
);

CREATE UNIQUE INDEX idx_raw_events_device_epoch_seq
    ON raw_events (device_id, epoch, seq)
    WHERE device_id IS NOT NULL AND epoch IS NOT NULL AND seq IS NOT NULL;

CREATE UNIQUE INDEX idx_raw_events_source_external_id
    ON raw_events (source, external_id)
    WHERE external_id IS NOT NULL;

-- 3. Normalized timeline facts derived from raw_events.
--    For pushed events, 1 raw_events row produces 1 events row.
--    If a future pull/import connector expands 1 raw item into N normalized rows,
--    each derived row uses a deterministic external_id suffix (e.g. "<id>#0").
CREATE TABLE events (
    id               TEXT PRIMARY KEY,
    raw_event_id     TEXT NOT NULL REFERENCES raw_events(id),
    device_id        TEXT REFERENCES devices(id),
    epoch            TEXT,
    seq              INTEGER,
    source           TEXT NOT NULL,
    kind             TEXT NOT NULL,
    external_id      TEXT,
    start_utc_ms     INTEGER NOT NULL,
    end_utc_ms       INTEGER NOT NULL CHECK (end_utc_ms >= start_utc_ms),
    tz_offset_secs   INTEGER NOT NULL,
    value            REAL,
    metadata         TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metadata)),
    created_at_utc_ms INTEGER NOT NULL,
    CHECK (
        (device_id IS NOT NULL AND epoch IS NOT NULL AND seq IS NOT NULL)
        OR external_id IS NOT NULL
    ),
    CHECK (
        kind != 'device_lifecycle'
        OR json_extract(metadata, '$.state') IN (
            'boot',
            'shutdown',
            'suspend',
            'resume',
            'agent_start',
            'agent_stop'
        )
    )
);

CREATE UNIQUE INDEX idx_events_device_epoch_seq
    ON events (device_id, epoch, seq)
    WHERE device_id IS NOT NULL AND epoch IS NOT NULL AND seq IS NOT NULL;

CREATE UNIQUE INDEX idx_events_source_external_id
    ON events (source, external_id)
    WHERE external_id IS NOT NULL;

CREATE INDEX idx_events_start_utc_ms
    ON events (start_utc_ms DESC);

CREATE INDEX idx_events_device_start
    ON events (device_id, start_utc_ms DESC);

CREATE INDEX idx_events_source_kind_start
    ON events (source, kind, start_utc_ms DESC);

CREATE INDEX idx_events_raw_event_id
    ON events (raw_event_id);

-- 4. Saved cursors and health status for pull/import connectors.
CREATE TABLE connector_state (
    connector           TEXT PRIMARY KEY,
    cursor              TEXT,
    backfill_done       INTEGER NOT NULL DEFAULT 0 CHECK (backfill_done IN (0, 1)),
    last_run_utc_ms     INTEGER,
    last_success_utc_ms INTEGER,
    last_error          TEXT,
    updated_at_utc_ms   INTEGER NOT NULL
);

-- 5. Derived cache of daily per-device coverage.
--    Fully rebuildable from `events` at any time without data loss.
CREATE TABLE coverage (
    device_id         TEXT NOT NULL REFERENCES devices(id),
    day               TEXT NOT NULL,
    tz_offset_secs    INTEGER NOT NULL,
    observed_secs     INTEGER NOT NULL DEFAULT 0 CHECK (observed_secs >= 0),
    asleep_secs       INTEGER NOT NULL DEFAULT 0 CHECK (asleep_secs >= 0),
    missing_secs      INTEGER NOT NULL DEFAULT 0 CHECK (missing_secs >= 0),
    event_count       INTEGER NOT NULL DEFAULT 0 CHECK (event_count >= 0),
    updated_at_utc_ms INTEGER NOT NULL,
    PRIMARY KEY (device_id, day)
);
