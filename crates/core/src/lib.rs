//! Shared domain types, constants, and validation helpers for Personal Telemetry Hub.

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
    /// Validates structural invariants before inserting into SQLite.
    pub fn validate(&self) -> Result<(), String> {
        if self.seq <= 0 {
            return Err("event seq must be > 0".to_owned());
        }
        if self.source.trim().is_empty() {
            return Err("event source must not be empty".to_owned());
        }
        if self.kind.trim().is_empty() {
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
        if self.kind == "device_lifecycle" {
            let state = self
                .metadata
                .get("state")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    format!(
                        "event seq {}: device_lifecycle event requires string metadata.state",
                        self.seq
                    )
                })?;
            state.parse::<LifecycleState>()?;
        }
        Ok(())
    }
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
}
