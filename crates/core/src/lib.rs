//! Shared domain types, constants, and validation helpers for Personal Telemetry Hub.

pub mod logging;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Human-readable project name used across server views and logs.
pub const PROJECT_NAME: &str = "Personal Telemetry Hub";

/// Maximum HTTP request body size accepted by `POST /v1/ingest` (1 MiB).
pub const MAX_INGEST_BODY_BYTES: usize = 1024 * 1024;

/// Maximum number of events allowed in a single `POST /v1/ingest` batch.
pub const MAX_BATCH_EVENTS: usize = 500;

/// Events with timestamps more than 5 minutes ahead of server `received_at_utc_ms`
/// are flagged for clock skew rather than silently rejected.
pub const FUTURE_SKEW_THRESHOLD_MS: i64 = 5 * 60 * 1000;

/// Maximum number of top processes allowed inside a `system_sample` event.
pub const MAX_TOP_PROCESSES: usize = 5;

/// Default idle threshold (2 minutes) for the Phase 3 laptop agent.
pub const DEFAULT_IDLE_THRESHOLD_SECS: u64 = 120;

/// Supported device categories registered in the `devices` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Laptop,
    Phone,
    Server,
    Other,
}

impl DeviceKind {
    /// Returns the canonical lowercase database string for this device kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Laptop => "laptop",
            Self::Phone => "phone",
            Self::Server => "server",
            Self::Other => "other",
        }
    }
}

impl std::str::FromStr for DeviceKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "laptop" => Ok(Self::Laptop),
            "phone" => Ok(Self::Phone),
            "server" => Ok(Self::Server),
            "other" => Ok(Self::Other),
            other => Err(format!(
                "invalid device kind '{other}'; expected laptop, phone, server, or other"
            )),
        }
    }
}

/// Allowed states for events with `kind = "device_lifecycle"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleState {
    Boot,
    Shutdown,
    Suspend,
    Resume,
    AgentStart,
    AgentStop,
}

impl LifecycleState {
    /// Returns the canonical lowercase string stored in `metadata.state`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Shutdown => "shutdown",
            Self::Suspend => "suspend",
            Self::Resume => "resume",
            Self::AgentStart => "agent_start",
            Self::AgentStop => "agent_stop",
        }
    }
}

impl std::str::FromStr for LifecycleState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "boot" => Ok(Self::Boot),
            "shutdown" => Ok(Self::Shutdown),
            "suspend" => Ok(Self::Suspend),
            "resume" => Ok(Self::Resume),
            "agent_start" => Ok(Self::AgentStart),
            "agent_stop" => Ok(Self::AgentStop),
            other => Err(format!(
                "invalid lifecycle state '{other}'; expected boot, shutdown, suspend, resume, agent_start, or agent_stop"
            )),
        }
    }
}

/// A single pushed event inside an `IngestBatchRequest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestEvent {
    pub seq: i64,
    pub source: String,
    pub kind: String,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub tz_offset_secs: i32,
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

impl IngestEvent {
    /// Validates structural invariants and enforces the per-kind metadata allow-list
    /// so disallowed fields (like window titles, paths, or command lines) are rejected before storage.
    pub fn validate(&self) -> Result<(), String> {
        if self.seq <= 0 {
            return Err("event seq must be > 0".to_owned());
        }
        let source = self.source.trim();
        if source.is_empty() {
            return Err("event source must not be empty".to_owned());
        }
        let kind = self.kind.trim();
        if kind.is_empty() {
            return Err("event kind must not be empty".to_owned());
        }
        if self.end_utc_ms < self.start_utc_ms {
            return Err(format!(
                "event seq {}: end_utc_ms ({}) < start_utc_ms ({})",
                self.seq, self.end_utc_ms, self.start_utc_ms
            ));
        }
        if let Some(v) = self.value
            && !v.is_finite()
        {
            return Err(format!("event seq {}: value must be finite", self.seq));
        }

        validate_metadata_allowlist(self.seq, kind, &self.metadata)?;
        Ok(())
    }
}

fn validate_metadata_allowlist(
    seq: i64,
    kind: &str,
    metadata: &Map<String, Value>,
) -> Result<(), String> {
    let allowed: &[&str] = match kind {
        "device_lifecycle" => &["state", "reason", "gap_secs", "agent_version", "previous_exit"],
        "app_focus" => &["app", "session_id", "closed_reason", "merged", "idle"],
        "system_sample" => &[
            "cpu_pct",
            "ram_used_mb",
            "ram_total_mb",
            "disk_read_kb_s",
            "disk_write_kb_s",
            "temp_c",
            "slowdown",
            "top_processes",
            "agent_cpu_pct",
            "agent_ram_mb",
        ],
        "screen_session" => &["app", "package", "category", "duration_ms"],
        "listen" => &[
            "track_name",
            "artist_name",
            "release_name",
            "recording_msid",
            "recording_mbid",
            "submission_client",
            "duration_approximate",
        ],
        other => {
            return Err(format!(
                "event seq {seq}: unsupported event kind '{other}' (not in allow-list)"
            ));
        }
    };

    for key in metadata.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!(
                "event seq {seq}: metadata key '{key}' is not allow-listed for kind '{kind}'"
            ));
        }
    }

    match kind {
        "device_lifecycle" => {
            let state = metadata
                .get("state")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    format!("event seq {seq}: device_lifecycle event requires string metadata.state")
                })?;
            state.parse::<LifecycleState>()?;
            if let Some(prev_exit) = metadata.get("previous_exit") {
                let val = prev_exit.as_str().ok_or_else(|| {
                    format!("event seq {seq}: previous_exit must be a string")
                })?;
                if !matches!(val, "clean" | "unclean") {
                    return Err(format!(
                        "event seq {seq}: invalid previous_exit '{val}'"
                    ));
                }
            }
        }
        "app_focus" => {
            let app = metadata
                .get("app")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!("event seq {seq}: app_focus event requires non-empty string metadata.app")
                })?;
            if app.contains('\\') || app.contains('/') {
                return Err(format!(
                    "event seq {seq}: metadata.app must be an executable name only, not a path"
                ));
            }
            if let Some(reason_val) = metadata.get("closed_reason") {
                let reason = reason_val.as_str().ok_or_else(|| {
                    format!("event seq {seq}: closed_reason must be a string")
                })?;
                if !matches!(
                    reason,
                    "app_switch"
                        | "idle"
                        | "suspend"
                        | "lock"
                        | "shutdown"
                        | "logoff"
                        | "flush"
                        | "pause"
                ) {
                    return Err(format!(
                        "event seq {seq}: invalid closed_reason '{reason}'"
                    ));
                }
            }
        }
        "system_sample" => {
            if let Some(procs_val) = metadata.get("top_processes") {
                let procs = procs_val.as_array().ok_or_else(|| {
                    format!("event seq {seq}: top_processes must be an array")
                })?;
                if procs.len() > MAX_TOP_PROCESSES {
                    return Err(format!(
                        "event seq {seq}: top_processes exceeds max of {MAX_TOP_PROCESSES}"
                    ));
                }
                for (idx, item) in procs.iter().enumerate() {
                    let obj = item.as_object().ok_or_else(|| {
                        format!("event seq {seq}: top_processes[{idx}] must be an object")
                    })?;
                    for k in obj.keys() {
                        if !matches!(k.as_str(), "name" | "cpu_pct" | "ram_mb") {
                            return Err(format!(
                                "event seq {seq}: top_processes[{idx}] key '{k}' is not allow-listed"
                            ));
                        }
                    }
                    let name = obj
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            format!("event seq {seq}: top_processes[{idx}].name must be a non-empty string")
                        })?;
                    if name.contains('\\') || name.contains('/') {
                        return Err(format!(
                            "event seq {seq}: top_processes[{idx}].name must be a process name only, not a path"
                        ));
                    }
                }
            }
        }
        _ => {}
    }

    Ok(())
}

/// Request body accepted by `POST /v1/ingest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestBatchRequest {
    pub epoch: String,
    pub events: Vec<IngestEvent>,
}

/// Acknowledgement returned by `POST /v1/ingest` so clients can safely prune
/// their local store-and-forward queue up through `highest_confirmed_seq`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestBatchResponse {
    pub accepted: usize,
    pub duplicates: usize,
    pub highest_confirmed_seq: Option<i64>,
    pub flagged_future_timestamps: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_lifecycle_metadata_state() {
        let mut metadata = Map::new();
        metadata.insert("state".to_owned(), Value::String("agent_start".to_owned()));
        let valid = IngestEvent {
            seq: 1,
            source: "laptop".to_owned(),
            kind: "device_lifecycle".to_owned(),
            start_utc_ms: 1000,
            end_utc_ms: 1000,
            tz_offset_secs: 19800,
            value: None,
            metadata,
        };
        assert!(valid.validate().is_ok());

        let mut bad_meta = Map::new();
        bad_meta.insert("state".to_owned(), Value::String("crashed".to_owned()));
        let invalid = IngestEvent {
            metadata: bad_meta,
            ..valid
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn metadata_allowlist_rejects_window_titles_paths_and_unknown_kinds() {
        let mut ok_focus = Map::new();
        ok_focus.insert("app".to_owned(), Value::String("code.exe".to_owned()));
        let base = IngestEvent {
            seq: 1,
            source: "laptop".to_owned(),
            kind: "app_focus".to_owned(),
            start_utc_ms: 1000,
            end_utc_ms: 2000,
            tz_offset_secs: 19800,
            value: None,
            metadata: ok_focus.clone(),
        };
        assert!(base.validate().is_ok());

        // Window title must be rejected.
        let mut with_title = ok_focus.clone();
        with_title.insert("window_title".to_owned(), Value::String("Secret Doc".to_owned()));
        assert!(
            IngestEvent {
                metadata: with_title,
                ..base.clone()
            }
            .validate()
            .is_err()
        );

        // Full path in app must be rejected.
        let mut with_path = Map::new();
        with_path.insert(
            "app".to_owned(),
            Value::String(r"C:\Program Files\App\app.exe".to_owned()),
        );
        assert!(
            IngestEvent {
                metadata: with_path,
                ..base.clone()
            }
            .validate()
            .is_err()
        );

        // top_processes allows name/cpu_pct/ram_mb up to 5, rejects cmdline/path.
        let mut sys_meta = Map::new();
        sys_meta.insert(
            "top_processes".to_owned(),
            serde_json::json!([{ "name": "rustc.exe", "cpu_pct": 45.0, "ram_mb": 512.0, "cmdline": "--secret" }]),
        );
        assert!(
            IngestEvent {
                kind: "system_sample".to_owned(),
                metadata: sys_meta,
                ..base.clone()
            }
            .validate()
            .is_err()
        );

        // Unknown kind rejected.
        assert!(
            IngestEvent {
                kind: "keystrokes".to_owned(),
                metadata: Map::new(),
                ..base
            }
            .validate()
            .is_err()
        );
    }
}
