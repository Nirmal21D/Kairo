-- Persistent, runtime-editable doomscroll settings (feed package list + continuous threshold).
CREATE TABLE doomscroll_config (
    id                INTEGER PRIMARY KEY CHECK (id = 1),
    packages          TEXT NOT NULL,
    threshold_mins    INTEGER NOT NULL CHECK (threshold_mins >= 1 AND threshold_mins <= 720),
    updated_at_utc_ms INTEGER NOT NULL
);
