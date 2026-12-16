-- Short-lived single-use pairing codes for QR / code-based device enrollment.

CREATE TABLE IF NOT EXISTS pairing_codes (
    id                TEXT PRIMARY KEY NOT NULL,
    code_hash         TEXT NOT NULL UNIQUE,
    device_name       TEXT NOT NULL,
    device_kind       TEXT NOT NULL CHECK (device_kind IN ('laptop', 'phone')),
    expires_at_utc_ms INTEGER NOT NULL,
    used_at_utc_ms    INTEGER,
    created_at_utc_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pairing_codes_expires ON pairing_codes(expires_at_utc_ms);
