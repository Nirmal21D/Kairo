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

        validate_metadata_allowlist(self.seq, kind, self.value, &self.metadata)?;
        Ok(())
    }
}

fn validate_metadata_allowlist(
    seq: i64,
    kind: &str,
    value: Option<f64>,
    metadata: &Map<String, Value>,
) -> Result<(), String> {
    let allowed: &[&str] = match kind {
        "device_lifecycle" => &["state", "reason", "gap_secs", "agent_version", "previous_exit"],
        "app_focus" => &[
            "app",
            "session_id",
            "closed_reason",
            "merged",
            "idle",
            "input_active_secs",
            "audio_active",
            "mic_active",
            "domain",
            "workspace",
            "audio_app",
        ],
        "system_sample" => &[
            "cpu_pct",
            "ram_used_mb",
            "ram_total_mb",
            "disk_read_kb_s",
            "disk_write_kb_s",
            "temp_c",
            "gpu_pct",
            "gpu_temp_c",
            "slowdown",
            "slowdown_reason",
            "docked",
            "audio_app",
            "top_processes",
            "agent_cpu_pct",
            "agent_ram_mb",
            "net_rx_kb_s",
            "net_tx_kb_s",
            "battery_pct",
            "on_ac_power",
            "audio_playing",
            "mic_in_use",
            "disk_free_pct",
        ],
        "screen_session" => &[
            "package",
            "app",
            "category",
            "session_id",
            "closed_reason",
            "duration_ms",
        ],
        "screen_state" => &["state", "reason"],
        "usage_checkpoint" => &["events_emitted", "sessions_emitted", "trigger"],
        "steps" => &["origin_package", "granularity"],
        "notification_summary" => &["package", "app", "count"],
        "battery_sample" => &[
            "battery_pct",
            "is_charging",
            "charge_source",
            "dnd_active",
            "ringer_mode",
            "brightness_pct",
            "bt_audio_connected",
            "net_transport",
        ],
        "health_summary" => &[
            "distance_m",
            "active_kcal",
            "exercise_mins",
            "exercise_type",
            "hc_sleep_mins",
            "origin_package",
        ],
        "calendar_block" => &["title", "response_status", "is_all_day", "calendar_id"],
        "code_activity" => &["provider", "commits", "prs_opened", "prs_merged", "repos_count"],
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
            if let Some(domain_val) = metadata.get("domain") {
                let d = domain_val.as_str().ok_or_else(|| {
                    format!("event seq {seq}: app_focus.domain must be a string")
                })?;
                validate_hostname_only(seq, "metadata.domain", d)?;
            }
            if let Some(ws_val) = metadata.get("workspace") {
                let ws = ws_val.as_str().ok_or_else(|| {
                    format!("event seq {seq}: app_focus.workspace must be a string")
                })?;
                validate_basename_only(seq, "metadata.workspace", ws)?;
            }
            if let Some(audio_val) = metadata.get("audio_app") {
                let a = audio_val
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        format!("event seq {seq}: app_focus.audio_app must be a non-empty string")
                    })?;
                validate_name_no_path_or_url(seq, "metadata.audio_app", a)?;
            }
        }
        "system_sample" => {
            if let Some(v) = metadata.get("gpu_pct") {
                let pct = v.as_f64().ok_or_else(|| {
                    format!("event seq {seq}: system_sample.gpu_pct must be numeric")
                })?;
                if !(0.0..=100.0).contains(&pct) {
                    return Err(format!(
                        "event seq {seq}: system_sample.gpu_pct ({pct}) out of range 0..=100"
                    ));
                }
            }
            if let Some(v) = metadata.get("gpu_temp_c") {
                let temp = v.as_f64().ok_or_else(|| {
                    format!("event seq {seq}: system_sample.gpu_temp_c must be numeric")
                })?;
                if !(-40.0..=150.0).contains(&temp) {
                    return Err(format!(
                        "event seq {seq}: system_sample.gpu_temp_c ({temp}) out of range"
                    ));
                }
            }
            if let Some(v) = metadata.get("slowdown_reason") {
                let reason = v.as_str().ok_or_else(|| {
                    format!("event seq {seq}: system_sample.slowdown_reason must be a string")
                })?;
                if !matches!(reason, "cpu" | "ram" | "disk" | "temp" | "gpu") {
                    return Err(format!(
                        "event seq {seq}: invalid system_sample.slowdown_reason '{reason}'"
                    ));
                }
            }
            if let Some(v) = metadata.get("docked")
                && v.as_bool().is_none()
            {
                return Err(format!("event seq {seq}: system_sample.docked must be a boolean"));
            }
            if let Some(v) = metadata.get("audio_app") {
                let a = v
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        format!("event seq {seq}: system_sample.audio_app must be a non-empty string")
                    })?;
                validate_name_no_path_or_url(seq, "metadata.audio_app", a)?;
            }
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
                    validate_name_no_path_or_url(seq, &format!("top_processes[{idx}].name"), name)?;
                }
            }
        }
        "screen_session" => {
            let pkg = metadata
                .get("package")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let app = metadata
                .get("app")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(ident) = pkg.or(app) else {
                return Err(format!(
                    "event seq {seq}: screen_session requires non-empty metadata.package or metadata.app"
                ));
            };
            validate_name_no_path_or_url(seq, "screen_session package/app", ident)?;
            if let Some(p) = pkg {
                validate_name_no_path_or_url(seq, "metadata.package", p)?;
            }
            if let Some(a) = app {
                validate_name_no_path_or_url(seq, "metadata.app", a)?;
            }
            if let Some(reason_val) = metadata.get("closed_reason") {
                let reason = reason_val.as_str().ok_or_else(|| {
                    format!("event seq {seq}: closed_reason must be a string")
                })?;
                if !matches!(
                    reason,
                    "app_switch"
                        | "screen_off"
                        | "keyguard_lock"
                        | "flush"
                        | "pause"
                        | "activity_pause"
                ) {
                    return Err(format!(
                        "event seq {seq}: invalid screen_session closed_reason '{reason}'"
                    ));
                }
            }
        }
        "screen_state" => {
            let state = metadata
                .get("state")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    format!("event seq {seq}: screen_state event requires string metadata.state")
                })?;
            if !matches!(state, "screen_on" | "screen_off" | "unlocked" | "locked") {
                return Err(format!(
                    "event seq {seq}: invalid screen_state '{state}'; expected screen_on, screen_off, unlocked, or locked"
                ));
            }
        }
        "usage_checkpoint" => {
            for count_key in ["events_emitted", "sessions_emitted"] {
                if let Some(v) = metadata.get(count_key)
                    && v.as_u64().is_none()
                {
                    return Err(format!(
                        "event seq {seq}: usage_checkpoint.{count_key} must be a non-negative integer"
                    ));
                }
            }
            if let Some(trigger_val) = metadata.get("trigger") {
                let trigger = trigger_val.as_str().ok_or_else(|| {
                    format!("event seq {seq}: usage_checkpoint.trigger must be a string")
                })?;
                if !matches!(
                    trigger,
                    "periodic_work" | "app_open" | "manual" | "pause" | "boot"
                ) {
                    return Err(format!(
                        "event seq {seq}: invalid usage_checkpoint trigger '{trigger}'"
                    ));
                }
            }
        }
        "steps" => {
            let Some(steps_val) = value else {
                return Err(format!(
                    "event seq {seq}: steps event requires numeric step count in value"
                ));
            };
            if steps_val < 0.0 {
                return Err(format!(
                    "event seq {seq}: steps value must be >= 0"
                ));
            }
            if let Some(origin) = metadata.get("origin_package").and_then(Value::as_str) {
                let trimmed = origin.trim();
                if trimmed.is_empty() {
                    return Err(format!(
                        "event seq {seq}: steps.origin_package must not be empty"
                    ));
                }
                validate_name_no_path_or_url(seq, "metadata.origin_package", trimmed)?;
            }
            if let Some(gran_val) = metadata.get("granularity") {
                let gran = gran_val.as_str().ok_or_else(|| {
                    format!("event seq {seq}: steps.granularity must be a string")
                })?;
                if !matches!(gran, "bucket" | "hourly" | "daily") {
                    return Err(format!(
                        "event seq {seq}: invalid steps granularity '{gran}'"
                    ));
                }
            }
        }
        "notification_summary" => {
            let pkg = metadata
                .get("package")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let app = metadata
                .get("app")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(ident) = pkg.or(app) else {
                return Err(format!(
                    "event seq {seq}: notification_summary requires non-empty metadata.package or metadata.app"
                ));
            };
            validate_name_no_path_or_url(seq, "notification_summary package/app", ident)?;
            if let Some(p) = pkg {
                validate_name_no_path_or_url(seq, "metadata.package", p)?;
            }
            if let Some(a) = app {
                validate_name_no_path_or_url(seq, "metadata.app", a)?;
            }
            if let Some(cnt) = metadata.get("count")
                && cnt.as_u64().is_none()
            {
                return Err(format!(
                    "event seq {seq}: notification_summary.count must be a non-negative integer"
                ));
            }
        }
        "battery_sample" => {
            if let Some(pct_val) = metadata.get("battery_pct") {
                let pct = pct_val.as_u64().ok_or_else(|| {
                    format!("event seq {seq}: battery_sample.battery_pct must be an integer 0..=100")
                })?;
                if pct > 100 {
                    return Err(format!(
                        "event seq {seq}: battery_sample.battery_pct ({pct}) out of range 0..=100"
                    ));
                }
            }
            if let Some(src_val) = metadata.get("charge_source") {
                let src = src_val.as_str().ok_or_else(|| {
                    format!("event seq {seq}: battery_sample.charge_source must be a string")
                })?;
                if !matches!(src, "ac" | "usb" | "wireless" | "battery") {
                    return Err(format!(
                        "event seq {seq}: invalid battery_sample charge_source '{src}'"
                    ));
                }
            }
            for bool_key in ["dnd_active", "bt_audio_connected"] {
                if let Some(v) = metadata.get(bool_key)
                    && v.as_bool().is_none()
                {
                    return Err(format!(
                        "event seq {seq}: battery_sample.{bool_key} must be a boolean"
                    ));
                }
            }
            if let Some(v) = metadata.get("ringer_mode") {
                let mode = v.as_str().ok_or_else(|| {
                    format!("event seq {seq}: battery_sample.ringer_mode must be a string")
                })?;
                if !matches!(mode, "normal" | "vibrate" | "silent") {
                    return Err(format!(
                        "event seq {seq}: invalid battery_sample.ringer_mode '{mode}'"
                    ));
                }
            }
            if let Some(v) = metadata.get("brightness_pct") {
                let pct = v.as_u64().ok_or_else(|| {
                    format!("event seq {seq}: battery_sample.brightness_pct must be an integer 0..=100")
                })?;
                if pct > 100 {
                    return Err(format!(
                        "event seq {seq}: battery_sample.brightness_pct ({pct}) out of range 0..=100"
                    ));
                }
            }
            if let Some(v) = metadata.get("net_transport") {
                let tr = v.as_str().ok_or_else(|| {
                    format!("event seq {seq}: battery_sample.net_transport must be a string")
                })?;
                if !matches!(tr, "wifi" | "cellular" | "offline") {
                    return Err(format!(
                        "event seq {seq}: invalid battery_sample.net_transport '{tr}'"
                    ));
                }
            }
        }
        "health_summary" => {
            for num_key in ["distance_m", "active_kcal", "exercise_mins", "hc_sleep_mins"] {
                if let Some(v) = metadata.get(num_key) {
                    let val = v.as_f64().ok_or_else(|| {
                        format!("event seq {seq}: health_summary.{num_key} must be numeric")
                    })?;
                    if val < 0.0 || !val.is_finite() {
                        return Err(format!(
                            "event seq {seq}: health_summary.{num_key} must be non-negative"
                        ));
                    }
                }
            }
            for str_key in ["exercise_type", "origin_package"] {
                if let Some(v) = metadata.get(str_key) {
                    let s = v.as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
                        format!("event seq {seq}: health_summary.{str_key} must be a non-empty string")
                    })?;
                    validate_name_no_path_or_url(seq, str_key, s)?;
                }
            }
        }
        "calendar_block" => {
            if let Some(v) = metadata.get("title") {
                let s = v.as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
                    format!("event seq {seq}: calendar_block.title must be a non-empty string")
                })?;
                validate_name_no_path_or_url(seq, "calendar_block.title", s)?;
            }
            if let Some(v) = metadata.get("response_status") {
                let st = v.as_str().ok_or_else(|| {
                    format!("event seq {seq}: calendar_block.response_status must be a string")
                })?;
                if !matches!(st, "accepted" | "tentative" | "needs_action" | "declined") {
                    return Err(format!(
                        "event seq {seq}: invalid calendar_block.response_status '{st}'"
                    ));
                }
            }
            if let Some(v) = metadata.get("is_all_day")
                && v.as_bool().is_none()
            {
                return Err(format!(
                    "event seq {seq}: calendar_block.is_all_day must be a boolean"
                ));
            }
        }
        "code_activity" => {
            if let Some(v) = metadata.get("provider") {
                let p = v.as_str().ok_or_else(|| {
                    format!("event seq {seq}: code_activity.provider must be a string")
                })?;
                if p != "github" {
                    return Err(format!(
                        "event seq {seq}: unsupported code_activity.provider '{p}'"
                    ));
                }
            }
            for cnt_key in ["commits", "prs_opened", "prs_merged", "repos_count"] {
                if let Some(v) = metadata.get(cnt_key)
                    && v.as_u64().is_none()
                {
                    return Err(format!(
                        "event seq {seq}: code_activity.{cnt_key} must be a non-negative integer"
                    ));
                }
            }
        }
        _ => {}
    }

    Ok(())
}

fn validate_name_no_path_or_url(seq: i64, field: &str, value: &str) -> Result<(), String> {
    if value.contains('\\') || value.contains('/') || value.contains("://") {
        return Err(format!(
            "event seq {seq}: {field} must be a bare executable/package name, not a path or URL"
        ));
    }
    Ok(())
}

fn validate_hostname_only(seq: i64, field: &str, raw: &str) -> Result<(), String> {
    let host = raw.trim();
    if host.is_empty()
        || host.len() > 253
        || host.contains("://")
        || host.contains('/')
        || host.contains('\\')
        || host.contains('?')
        || host.contains('=')
        || host.contains('&')
        || host.contains('#')
        || host.contains(':')
        || host.chars().any(char::is_whitespace)
        || (!host.contains('.') && !host.eq_ignore_ascii_case("localhost"))
    {
        return Err(format!(
            "event seq {seq}: {field} must be a hostname only (no scheme, path, query, or whitespace)"
        ));
    }
    Ok(())
}

fn validate_basename_only(seq: i64, field: &str, raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains("..")
    {
        return Err(format!(
            "event seq {seq}: {field} must be a single folder basename without path separators"
        ));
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
                ..base.clone()
            }
            .validate()
            .is_err()
        );

        // Phone event kinds: screen_session (no kind_detail!), screen_state, usage_checkpoint, steps.
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "screen_session".to_owned(),
                metadata: serde_json::json!({
                    "package": "com.google.android.youtube",
                    "category": "feed",
                    "closed_reason": "screen_off",
                    "session_id": "s1"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );

        // kind_detail and content fields must be rejected on screen_session.
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "screen_session".to_owned(),
                metadata: serde_json::json!({
                    "package": "com.google.android.youtube",
                    "kind_detail": "foreground"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "screen_session".to_owned(),
                metadata: serde_json::json!({
                    "package": "org.mozilla.firefox",
                    "url": "https://example.com/secret"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );

        // screen_state, usage_checkpoint, and steps validation.
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "screen_session".to_owned(),
                metadata: serde_json::json!({
                    "package": "com.sec.android.app.camera",
                    "app": "Camera",
                    "closed_reason": "activity_pause"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "screen_session".to_owned(),
                metadata: serde_json::json!({
                    "package": "com.sec.android.app.camera",
                    "app": "Camera",
                    "closed_reason": "bogus_reason"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        for reason in ["usage_events", "broadcast_receiver", "power_manager_reconcile"] {
            assert!(
                IngestEvent {
                    source: "phone".to_owned(),
                    kind: "screen_state".to_owned(),
                    metadata: serde_json::json!({"state": "screen_off", "reason": reason})
                        .as_object()
                        .unwrap()
                        .clone(),
                    ..base.clone()
                }
                .validate()
                .is_ok()
            );
        }
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "usage_checkpoint".to_owned(),
                metadata: serde_json::json!({
                    "events_emitted": 12,
                    "sessions_emitted": 4,
                    "trigger": "periodic_work"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        // No app names or content permitted on usage_checkpoint.
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "usage_checkpoint".to_owned(),
                metadata: serde_json::json!({"package": "com.foo"})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "steps".to_owned(),
                value: Some(4200.0),
                metadata: serde_json::json!({
                    "origin_package": "com.sec.android.app.shealth",
                    "granularity": "daily"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );

        // New notification_summary & battery_sample + extended laptop focus/system fields.
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "notification_summary".to_owned(),
                value: Some(4.0),
                metadata: serde_json::json!({"package": "(private)", "app": "(private)", "count": 4})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "notification_summary".to_owned(),
                value: Some(1.0),
                metadata: serde_json::json!({"package": "com.reddit.frontpage", "title": "secret"})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "battery_sample".to_owned(),
                value: Some(82.0),
                metadata: serde_json::json!({"battery_pct": 82, "is_charging": true, "charge_source": "ac"})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        assert!(
            IngestEvent {
                source: "laptop".to_owned(),
                kind: "system_sample".to_owned(),
                metadata: serde_json::json!({
                    "cpu_pct": 14.5,
                    "gpu_pct": 33.0,
                    "gpu_temp_c": 61.5,
                    "slowdown": true,
                    "slowdown_reason": "ram",
                    "docked": true,
                    "audio_app": "spotify.exe",
                    "net_rx_kb_s": 210.4,
                    "net_tx_kb_s": 18.2,
                    "battery_pct": 88,
                    "on_ac_power": true,
                    "audio_playing": true,
                    "mic_in_use": false,
                    "disk_free_pct": 42.5
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );

        // Phase 2 allow-list checks: domain/workspace, phone context, health/calendar/code.
        assert!(
            IngestEvent {
                source: "laptop".to_owned(),
                kind: "app_focus".to_owned(),
                metadata: serde_json::json!({
                    "app": "brave.exe",
                    "domain": "github.com",
                    "workspace": "Personal Pro",
                    "audio_app": "spotify.exe"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        assert!(
            IngestEvent {
                source: "laptop".to_owned(),
                kind: "app_focus".to_owned(),
                metadata: serde_json::json!({"app": "brave.exe", "domain": "https://github.com/a?b=1"})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            IngestEvent {
                source: "laptop".to_owned(),
                kind: "app_focus".to_owned(),
                metadata: serde_json::json!({"app": "Code.exe", "workspace": "C:\\Users\\nirma\\repo"})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "battery_sample".to_owned(),
                metadata: serde_json::json!({
                    "battery_pct": 75,
                    "dnd_active": true,
                    "ringer_mode": "silent",
                    "brightness_pct": 40,
                    "bt_audio_connected": true,
                    "net_transport": "wifi"
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        assert!(
            IngestEvent {
                source: "phone".to_owned(),
                kind: "health_summary".to_owned(),
                metadata: serde_json::json!({
                    "distance_m": 2400.0,
                    "active_kcal": 180.5,
                    "exercise_mins": 30,
                    "exercise_type": "running",
                    "hc_sleep_mins": 420
                })
                .as_object()
                .unwrap()
                .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        assert!(
            IngestEvent {
                source: "calendar".to_owned(),
                kind: "calendar_block".to_owned(),
                metadata: serde_json::json!({"title": "busy", "response_status": "accepted", "is_all_day": false})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base.clone()
            }
            .validate()
            .is_ok()
        );
        assert!(
            IngestEvent {
                source: "github".to_owned(),
                kind: "code_activity".to_owned(),
                metadata: serde_json::json!({"provider": "github", "commits": 4, "prs_opened": 1})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..base
            }
            .validate()
            .is_ok()
        );
    }
}
