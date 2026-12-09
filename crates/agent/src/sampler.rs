use std::sync::{Arc, Condvar, Mutex};

use serde_json::{Map, Value, json};
use telemetry_core::{IngestEvent, LifecycleState};
use ulid::Ulid;

use crate::queue::PriorAgentState;

/// Event ready to be assigned a monotonic `seq` and persisted into `LocalQueue`.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingEvent {
    pub source: String,
    pub kind: String,
    pub start_utc_ms: i64,
    pub end_utc_ms: i64,
    pub tz_offset_secs: i32,
    pub value: Option<f64>,
    pub metadata: Map<String, Value>,
}

impl PendingEvent {
    pub fn into_ingest_event(&self, seq: i64) -> IngestEvent {
        IngestEvent {
            seq,
            source: self.source.clone(),
            kind: self.kind.clone(),
            start_utc_ms: self.start_utc_ms,
            end_utc_ms: self.end_utc_ms,
            tz_offset_secs: self.tz_offset_secs,
            value: self.value,
            metadata: self.metadata.clone(),
        }
    }
}

/// Top-process summary (executable name, CPU%, RAM MB only — never path or cmdline).
#[derive(Debug, Clone, PartialEq)]
pub struct TopProcess {
    pub name: String,
    pub cpu_pct: f64,
    pub ram_mb: f64,
}

/// Snapshot of system metrics & agent self-overhead captured on a sampling tick.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SystemSnapshot {
    pub cpu_pct: f64,
    pub ram_used_mb: f64,
    pub ram_total_mb: f64,
    pub disk_read_kb_s: f64,
    pub disk_write_kb_s: f64,
    pub temp_c: Option<f64>,
    pub top_processes: Vec<TopProcess>,
    pub agent_cpu_pct: f64,
    pub agent_ram_mb: f64,
    pub net_rx_kb_s: f64,
    pub net_tx_kb_s: f64,
    pub disk_free_pct: Option<f64>,
    pub battery_pct: Option<u8>,
    pub on_ac_power: Option<bool>,
    pub audio_playing: bool,
    pub mic_in_use: bool,
    pub gpu_pct: Option<f64>,
    pub gpu_temp_c: Option<f64>,
    pub docked: bool,
    pub audio_app: Option<String>,
}

/// How ignored applications should be handled by the collector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IgnoreMode {
    /// Replace ignored executable names with `"(private)"` so time stays visible without naming the app.
    #[default]
    Private,
    /// Omit ignored apps entirely (no `app_focus` event recorded and stripped from `top_processes`).
    Omit,
}

#[derive(Debug, Clone)]
pub struct SamplerConfig {
    pub flush_interval_ms: i64,
    pub idle_threshold_ms: u64,
    pub system_sample_interval_ms: i64,
    pub sleep_jump_threshold_ms: i64,
    pub post_resume_slowdown_grace_ms: i64,
    pub slowdown_cpu_pct: f64,
    pub slowdown_temp_c: f64,
    pub slowdown_ram_pct: f64,
    pub low_freq_proc_every_n: u32,
    pub ignored_apps: Vec<String>,
    pub ignore_mode: IgnoreMode,
    /// Audio playback idle suppression is opt-in (off by default) so background music doesn't hide real idle gaps.
    pub suppress_idle_on_audio: bool,
    /// Maximum idle milliseconds allowed while opted-in audio playback suppresses idle (30m cap).
    pub max_audio_idle_ms: u64,
}

impl Default for SamplerConfig {
    fn default() -> Self {
        Self {
            flush_interval_ms: 60_000,
            idle_threshold_ms: 120_000, // 2 minutes default
            system_sample_interval_ms: 15_000,
            sleep_jump_threshold_ms: 15_000,
            post_resume_slowdown_grace_ms: 60_000, // 60s grace after resume to avoid wake CPU spikes
            slowdown_cpu_pct: 80.0,
            slowdown_temp_c: 85.0,
            slowdown_ram_pct: 95.0,
            low_freq_proc_every_n: 20, // ~5 minutes at 15s cadence
            ignored_apps: Vec::new(),
            ignore_mode: IgnoreMode::Private,
            suppress_idle_on_audio: false,
            max_audio_idle_ms: 1_800_000,
        }
    }
}

pub struct TickInput {
    pub now_wall_ms: i64,
    pub tz_offset_secs: i32,
    pub mono_elapsed_ms: i64,
    pub active_app: Option<String>,
    pub idle_ms: u64,
    pub is_locked: bool,
    pub metrics: SystemSnapshot,
}

/// Synchronization handle notified when the Tokio loop finishes persisting `WM_ENDSESSION`.
#[derive(Debug, Clone)]
pub struct SessionEndAck {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl SessionEndAck {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn notify_done(&self) {
        let (lock, cvar) = &*self.inner;
        let mut done = lock.lock().unwrap();
        *done = true;
        cvar.notify_all();
    }

    pub fn wait_timeout(&self, timeout: std::time::Duration) {
        let (lock, cvar) = &*self.inner;
        let guard = lock.lock().unwrap();
        if !*guard {
            let _ = cvar.wait_timeout(guard, timeout);
        }
    }
}

/// OS power / display / session-end transitions received from Windows `WM_POWERBROADCAST`
/// and `WM_ENDSESSION`.
#[derive(Debug, Clone)]
pub enum PowerEvent {
    Suspend { wall_ms: i64, tz_offset_secs: i32 },
    Resume { wall_ms: i64, tz_offset_secs: i32 },
    DisplayOff { wall_ms: i64 },
    DisplayOn,
    SessionEnding {
        wall_ms: i64,
        tz_offset_secs: i32,
        is_logoff: bool,
        ack: Option<SessionEndAck>,
    },
    EndSessionCancelled,
}

#[derive(Debug, Clone)]
struct OpenSession {
    session_id: String,
    app: String,
    start_utc_ms: i64,
    tz_offset_secs: i32,
    input_active_ms: i64,
    audio_active: bool,
    mic_active: bool,
    audio_app: Option<String>,
    domain: Option<String>,
}

/// Deterministic state machine for Option A sampling:
/// merges consecutive same-app ticks up to 60s, closes sessions cleanly at
/// suspend/lock/idle/display-off time, and emits slowdown-triggered system samples.
pub struct ActivityTracker {
    cfg: SamplerConfig,
    open_session: Option<OpenSession>,
    last_wall_ms: Option<i64>,
    last_system_sample_ms: Option<i64>,
    normal_samples_since_procs: u32,
    suspended_at_ms: Option<i64>,
    suspended_ticks: u32,
    suppress_slowdown_until_ms: Option<i64>,
    display_off: bool,
}

impl ActivityTracker {
    pub fn new(cfg: SamplerConfig) -> Self {
        Self {
            cfg,
            open_session: None,
            last_wall_ms: None,
            last_system_sample_ms: None,
            normal_samples_since_procs: 0,
            suspended_at_ms: None,
            suspended_ticks: 0,
            suppress_slowdown_until_ms: None,
            display_off: false,
        }
    }

    /// Updates the ignored application list and mode at runtime (e.g. when `ignore-apps.txt` reloads).
    pub fn set_ignored_apps(&mut self, ignored_apps: Vec<String>, ignore_mode: IgnoreMode) {
        self.cfg.ignored_apps = ignored_apps;
        self.cfg.ignore_mode = ignore_mode;
    }

    /// Determines whether the OS booted/restarted since the previous run, immune to
    /// Hibernate/Resume (where `GetTickCount64` advances) and NTP clock corrections.
    pub fn is_fresh_boot(
        now_wall_ms: i64,
        uptime_ms: u64,
        prior: Option<&PriorAgentState>,
    ) -> bool {
        let Some(prev) = prior else {
            return uptime_ms > 0;
        };
        if prev.is_first_run {
            return uptime_ms > 0;
        }
        // 1. OS tick counter reset to a smaller value -> unambiguous reboot/restart.
        if let Some(prev_uptime) = prev.previous_uptime_ms
            && uptime_ms < prev_uptime
        {
            return true;
        }
        // 2. More wall time elapsed since last run than the OS has been up (+60s NTP margin)
        //    -> machine must have rebooted in the gap (e.g., short prior run then long power-off).
        if let Some(prev_wall) = prev.previous_wall_ms {
            let wall_gap = now_wall_ms.saturating_sub(prev_wall);
            let uptime_i64 = i64::try_from(uptime_ms).unwrap_or(i64::MAX);
            if wall_gap > uptime_i64.saturating_add(60_000) {
                return true;
            }
        }
        false
    }

    /// Emits `boot` (only when an actual OS boot/restart occurred) and `agent_start`
    /// (tagged with `previous_exit: "unclean"` if the prior run crashed/was killed).
    pub fn startup_events(
        &self,
        now_wall_ms: i64,
        tz_offset_secs: i32,
        uptime_ms: u64,
        prior: Option<&PriorAgentState>,
    ) -> Vec<PendingEvent> {
        let mut out = Vec::new();
        if Self::is_fresh_boot(now_wall_ms, uptime_ms, prior) {
            let boot_wall_ms =
                now_wall_ms.saturating_sub(i64::try_from(uptime_ms).unwrap_or(i64::MAX));
            out.push(lifecycle_event(
                LifecycleState::Boot,
                boot_wall_ms,
                tz_offset_secs,
                Some("os_uptime"),
                None,
                None,
            ));
        }

        let prev_exit = match prior {
            Some(p) if !p.is_first_run && !p.previous_clean_exit => Some("unclean"),
            _ => None,
        };
        out.push(lifecycle_event(
            LifecycleState::AgentStart,
            now_wall_ms,
            tz_offset_secs,
            None,
            Some(env!("CARGO_PKG_VERSION")),
            prev_exit,
        ));
        out
    }

    /// Handles OS power/display/session-end notifications immediately.
    pub fn on_power_event(&mut self, event: PowerEvent) -> Vec<PendingEvent> {
        let mut out = Vec::new();
        match event {
            PowerEvent::Suspend {
                wall_ms,
                tz_offset_secs,
            } => {
                if let Some(sess) = self.open_session.take() {
                    out.push(build_app_focus(&sess, wall_ms, "suspend"));
                }
                if self.suspended_at_ms.is_none() {
                    self.suspended_at_ms = Some(wall_ms);
                    self.suspended_ticks = 0;
                    out.push(lifecycle_event(
                        LifecycleState::Suspend,
                        wall_ms,
                        tz_offset_secs,
                        Some("power_notify"),
                        None,
                        None,
                    ));
                }
                self.last_wall_ms = Some(wall_ms);
            }
            PowerEvent::Resume {
                wall_ms,
                tz_offset_secs,
            } => {
                // Windows may fire both APMRESUMEAUTOMATIC and APMRESUMESUSPEND; emit once per suspend.
                self.suspended_ticks = 0;
                self.suppress_slowdown_until_ms =
                    Some(wall_ms.saturating_add(self.cfg.post_resume_slowdown_grace_ms));
                if let Some(susp_ms) = self.suspended_at_ms.take() {
                    let gap_secs = wall_ms.saturating_sub(susp_ms) / 1000;
                    out.push(lifecycle_event(
                        LifecycleState::Resume,
                        wall_ms,
                        tz_offset_secs,
                        Some(&format!("gap_secs:{gap_secs}")),
                        None,
                        None,
                    ));
                }
                self.display_off = false;
                self.last_wall_ms = Some(wall_ms);
            }
            PowerEvent::DisplayOff { wall_ms } => {
                self.display_off = true;
                if let Some(sess) = self.open_session.take() {
                    out.push(build_app_focus(&sess, wall_ms, "idle"));
                }
            }
            PowerEvent::DisplayOn => {
                self.display_off = false;
            }
            PowerEvent::SessionEnding {
                wall_ms,
                tz_offset_secs,
                is_logoff,
                ..
            } => {
                let (focus_reason, lc_state, lc_reason) = if is_logoff {
                    ("logoff", LifecycleState::AgentStop, "logoff")
                } else {
                    ("shutdown", LifecycleState::Shutdown, "os_shutdown")
                };
                if let Some(sess) = self.open_session.take() {
                    out.push(build_app_focus(&sess, wall_ms, focus_reason));
                }
                out.push(lifecycle_event(
                    lc_state,
                    wall_ms,
                    tz_offset_secs,
                    Some(lc_reason),
                    None,
                    None,
                ));
            }
            PowerEvent::EndSessionCancelled => {}
        }
        out
    }

    /// Advances the tracker by one sampling tick and returns events to enqueue.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_tick(&mut self, input: TickInput) -> Vec<PendingEvent> {
        self.on_tick_with_domain(input, None)
    }

    /// Advances the tracker by one sampling tick, attaching an optional sanitized browser domain
    /// when the foreground app is a known browser.
    pub fn on_tick_with_domain(
        &mut self,
        input: TickInput,
        browser_domain: Option<&str>,
    ) -> Vec<PendingEvent> {
        let mut out = Vec::new();

        // Wait briefly if a tick wakes up right before PBT_APMRESUMEAUTOMATIC arrives so
        // `resume` always precedes post-wake samples/sessions (with a 2-tick safety fallback).
        if let Some(susp_ms) = self.suspended_at_ms {
            if self.suspended_ticks < 2 {
                self.suspended_ticks += 1;
                self.last_wall_ms = Some(input.now_wall_ms);
                return out;
            }
            self.suspended_at_ms = None;
            self.suspended_ticks = 0;
            self.suppress_slowdown_until_ms = Some(
                input
                    .now_wall_ms
                    .saturating_add(self.cfg.post_resume_slowdown_grace_ms),
            );
            let gap_secs = input.now_wall_ms.saturating_sub(susp_ms) / 1000;
            out.push(lifecycle_event(
                LifecycleState::Resume,
                input.now_wall_ms,
                input.tz_offset_secs,
                Some(&format!("gap_secs:{gap_secs}")),
                None,
                None,
            ));
        }

        // 1. Secondary fallback: detect sleep/suspend via monotonic vs wall clock divergence
        //    if OS power notification was not already delivered.
        if self.suspended_at_ms.is_none()
            && let Some(prev_wall) = self.last_wall_ms
        {
            let wall_delta = input.now_wall_ms.saturating_sub(prev_wall);
            let jump = wall_delta.saturating_sub(input.mono_elapsed_ms);
            if jump > self.cfg.sleep_jump_threshold_ms {
                if let Some(sess) = self.open_session.take() {
                    out.push(build_app_focus(&sess, prev_wall, "suspend"));
                }
                let gap_secs = wall_delta / 1000;
                self.suppress_slowdown_until_ms = Some(
                    input
                        .now_wall_ms
                        .saturating_add(self.cfg.post_resume_slowdown_grace_ms),
                );
                out.push(lifecycle_event(
                    LifecycleState::Suspend,
                    prev_wall,
                    input.tz_offset_secs,
                    Some("clock_jump"),
                    None,
                    None,
                ));
                out.push(lifecycle_event(
                    LifecycleState::Resume,
                    input.now_wall_ms,
                    input.tz_offset_secs,
                    Some(&format!("gap_secs:{gap_secs}")),
                    None,
                    None,
                ));
            }
        }

        // Apply configured ignore list consistently to active_app, audio_app, and system top_processes.
        let effective_app = input
            .active_app
            .as_deref()
            .and_then(|name| filter_app_name(name, &self.cfg.ignored_apps, self.cfg.ignore_mode));
        let effective_audio_app = input
            .metrics
            .audio_app
            .as_deref()
            .and_then(|name| filter_app_name(name, &self.cfg.ignored_apps, self.cfg.ignore_mode));
        let effective_domain = effective_app
            .as_deref()
            .filter(|app| is_browser_exe(app))
            .and(browser_domain)
            .map(str::to_owned);

        // 2. Handle workstation lock, display-off, or idle threshold.
        //    - Active mic (`mic_in_use`) keeps a call session alive;
        //    - `audio_playing` suppresses idle ONLY when opted in and bounded by `max_audio_idle_ms`.
        let audio_guards_idle = self.cfg.suppress_idle_on_audio
            && input.metrics.audio_playing
            && input.idle_ms < self.cfg.max_audio_idle_ms;
        let is_media_or_call_active = audio_guards_idle || input.metrics.mic_in_use;
        let idle_beyond_threshold =
            input.idle_ms >= self.cfg.idle_threshold_ms && !is_media_or_call_active;
        let input_this_tick = input.idle_ms < u64::try_from(input.mono_elapsed_ms.max(2_500)).unwrap_or(2_500);

        if input.is_locked {
            if let Some(sess) = self.open_session.take() {
                out.push(build_app_focus(&sess, input.now_wall_ms, "lock"));
            }
        } else if self.display_off || idle_beyond_threshold {
            if let Some(sess) = self.open_session.take() {
                let close_at = self.last_wall_ms.unwrap_or(input.now_wall_ms).max(sess.start_utc_ms);
                out.push(build_app_focus(&sess, close_at, "idle"));
            }
        } else {
            // Active, unlocked user session.
            match (self.open_session.as_mut(), effective_app.as_deref()) {
                (Some(sess), Some(app)) if sess.app == app && sess.domain == effective_domain => {
                    if input_this_tick {
                        sess.input_active_ms += input.mono_elapsed_ms.clamp(0, 15_000);
                    }
                    sess.audio_active |= input.metrics.audio_playing;
                    sess.mic_active |= input.metrics.mic_in_use;
                    if sess.audio_app.is_none() {
                        sess.audio_app = effective_audio_app.clone();
                    }
                    if input.now_wall_ms.saturating_sub(sess.start_utc_ms)
                        >= self.cfg.flush_interval_ms
                    {
                        out.push(build_app_focus(sess, input.now_wall_ms, "flush"));
                        sess.start_utc_ms = input.now_wall_ms;
                        sess.tz_offset_secs = input.tz_offset_secs;
                        sess.input_active_ms = 0;
                        sess.audio_active = input.metrics.audio_playing;
                        sess.mic_active = input.metrics.mic_in_use;
                        sess.audio_app = effective_audio_app.clone();
                    }
                }
                (Some(_), Some(new_app)) => {
                    let prev = self.open_session.take().unwrap();
                    out.push(build_app_focus(&prev, input.now_wall_ms, "app_switch"));
                    self.open_session = Some(OpenSession {
                        session_id: Ulid::new().to_string(),
                        app: new_app.to_owned(),
                        start_utc_ms: input.now_wall_ms,
                        tz_offset_secs: input.tz_offset_secs,
                        input_active_ms: if input_this_tick {
                            input.mono_elapsed_ms.clamp(0, 15_000)
                        } else {
                            0
                        },
                        audio_active: input.metrics.audio_playing,
                        mic_active: input.metrics.mic_in_use,
                        audio_app: effective_audio_app.clone(),
                        domain: effective_domain.clone(),
                    });
                }
                (Some(_), None) => {
                    let prev = self.open_session.take().unwrap();
                    out.push(build_app_focus(&prev, input.now_wall_ms, "app_switch"));
                }
                (None, Some(new_app)) => {
                    self.open_session = Some(OpenSession {
                        session_id: Ulid::new().to_string(),
                        app: new_app.to_owned(),
                        start_utc_ms: input.now_wall_ms,
                        tz_offset_secs: input.tz_offset_secs,
                        input_active_ms: if input_this_tick {
                            input.mono_elapsed_ms.clamp(0, 15_000)
                        } else {
                            0
                        },
                        audio_active: input.metrics.audio_playing,
                        mic_active: input.metrics.mic_in_use,
                        audio_app: effective_audio_app.clone(),
                        domain: effective_domain.clone(),
                    });
                }
                (None, None) => {}
            }
        }

        // 3. Emit system_sample at 15s cadence, or immediately at 5s when slowing down.
        let ram_pct = if input.metrics.ram_total_mb > 0.0 {
            (input.metrics.ram_used_mb / input.metrics.ram_total_mb) * 100.0
        } else {
            0.0
        };
        let raw_slowdown = input.metrics.cpu_pct >= self.cfg.slowdown_cpu_pct
            || input
                .metrics
                .temp_c
                .is_some_and(|t| t >= self.cfg.slowdown_temp_c)
            || ram_pct >= self.cfg.slowdown_ram_pct;
        let in_resume_grace = self
            .suppress_slowdown_until_ms
            .is_some_and(|until| input.now_wall_ms < until);
        if !in_resume_grace {
            self.suppress_slowdown_until_ms = None;
        }
        let is_slowdown = !in_resume_grace && raw_slowdown;

        let due = self
            .last_system_sample_ms
            .is_none_or(|last| input.now_wall_ms.saturating_sub(last) >= self.cfg.system_sample_interval_ms);

        if is_slowdown || due {
            let include_procs = if is_slowdown {
                self.normal_samples_since_procs = 0;
                true
            } else {
                self.normal_samples_since_procs = self.normal_samples_since_procs.saturating_add(1);
                if self.normal_samples_since_procs >= self.cfg.low_freq_proc_every_n {
                    self.normal_samples_since_procs = 0;
                    true
                } else {
                    false
                }
            };

            let sanitized_procs = sanitize_top_processes(
                &input.metrics.top_processes,
                &self.cfg.ignored_apps,
                self.cfg.ignore_mode,
            );
            let slowdown_reason = if is_slowdown {
                classify_slowdown_reason(&input.metrics, &self.cfg)
            } else {
                None
            };
            out.push(build_system_sample(
                input.now_wall_ms,
                input.tz_offset_secs,
                &input.metrics,
                is_slowdown,
                slowdown_reason,
                effective_audio_app.as_deref(),
                include_procs,
                sanitized_procs.as_deref(),
            ));
            self.last_system_sample_ms = Some(input.now_wall_ms);
        }

        self.last_wall_ms = Some(input.now_wall_ms);
        out
    }

    /// Closes any open `app_focus` session when collection pauses (`agent.pause` created)
    /// and emits `agent_stop` (`reason: "paused"`).
    pub fn flush_pause(&mut self, now_wall_ms: i64, tz_offset_secs: i32) -> Vec<PendingEvent> {
        let mut out = Vec::new();
        if let Some(sess) = self.open_session.take() {
            out.push(build_app_focus(&sess, now_wall_ms, "pause"));
        }
        self.last_wall_ms = None;
        self.last_system_sample_ms = None;
        self.suspended_at_ms = None;
        self.suspended_ticks = 0;
        out.push(lifecycle_event(
            LifecycleState::AgentStop,
            now_wall_ms,
            tz_offset_secs,
            Some("paused"),
            None,
            None,
        ));
        out
    }

    /// Resumes collection after `agent.pause` is removed and emits `agent_start` (`reason: "resumed"`).
    pub fn resume_from_pause(&mut self, now_wall_ms: i64, tz_offset_secs: i32) -> PendingEvent {
        self.last_wall_ms = Some(now_wall_ms);
        self.last_system_sample_ms = None;
        lifecycle_event(
            LifecycleState::AgentStart,
            now_wall_ms,
            tz_offset_secs,
            Some("resumed"),
            Some(env!("CARGO_PKG_VERSION")),
            None,
        )
    }

    /// Closes any open `app_focus` session cleanly and returns final shutdown events.
    pub fn flush_shutdown(&mut self, now_wall_ms: i64, tz_offset_secs: i32) -> Vec<PendingEvent> {
        let mut out = Vec::new();
        if let Some(sess) = self.open_session.take() {
            out.push(build_app_focus(&sess, now_wall_ms, "shutdown"));
        }
        out.push(lifecycle_event(
            LifecycleState::AgentStop,
            now_wall_ms,
            tz_offset_secs,
            Some("clean_exit"),
            None,
            None,
        ));
        out
    }
}

fn build_app_focus(sess: &OpenSession, end_utc_ms: i64, closed_reason: &str) -> PendingEvent {
    let end = end_utc_ms.max(sess.start_utc_ms);
    let duration_secs = (end - sess.start_utc_ms) as f64 / 1000.0;
    let mut metadata = Map::new();
    metadata.insert("app".to_owned(), json!(sess.app));
    metadata.insert("session_id".to_owned(), json!(sess.session_id));
    metadata.insert("closed_reason".to_owned(), json!(closed_reason));
    metadata.insert("merged".to_owned(), json!(true));
    metadata.insert("idle".to_owned(), json!(false));
    metadata.insert(
        "input_active_secs".to_owned(),
        json!((sess.input_active_ms + 500) / 1000),
    );
    if sess.audio_active {
        metadata.insert("audio_active".to_owned(), json!(true));
    }
    if sess.mic_active {
        metadata.insert("mic_active".to_owned(), json!(true));
    }
    if let Some(ref audio_app) = sess.audio_app {
        metadata.insert("audio_app".to_owned(), json!(audio_app));
    }
    if let Some(ref domain) = sess.domain {
        metadata.insert("domain".to_owned(), json!(domain));
    }

    PendingEvent {
        source: "laptop".to_owned(),
        kind: "app_focus".to_owned(),
        start_utc_ms: sess.start_utc_ms,
        end_utc_ms: end,
        tz_offset_secs: sess.tz_offset_secs,
        value: Some(duration_secs),
        metadata,
    }
}

fn filter_app_name(name: &str, ignored: &[String], mode: IgnoreMode) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if ignored.iter().any(|entry| entry.eq_ignore_ascii_case(trimmed)) {
        match mode {
            IgnoreMode::Private => Some("(private)".to_owned()),
            IgnoreMode::Omit => None,
        }
    } else {
        Some(trimmed.to_owned())
    }
}

fn sanitize_top_processes(
    procs: &[TopProcess],
    ignored: &[String],
    mode: IgnoreMode,
) -> Option<Vec<TopProcess>> {
    if ignored.is_empty() {
        return None;
    }
    let out: Vec<TopProcess> = procs
        .iter()
        .filter_map(|p| {
            filter_app_name(&p.name, ignored, mode).map(|name| TopProcess {
                name,
                cpu_pct: p.cpu_pct,
                ram_mb: p.ram_mb,
            })
        })
        .collect();
    Some(out)
}

pub fn classify_slowdown_reason(
    metrics: &SystemSnapshot,
    cfg: &SamplerConfig,
) -> Option<&'static str> {
    let ram_pct = if metrics.ram_total_mb > 0.0 {
        (metrics.ram_used_mb / metrics.ram_total_mb) * 100.0
    } else {
        0.0
    };
    if metrics.temp_c.is_some_and(|t| t >= cfg.slowdown_temp_c)
        || metrics.gpu_temp_c.is_some_and(|t| t >= cfg.slowdown_temp_c)
    {
        return Some("temp");
    }
    if ram_pct >= cfg.slowdown_ram_pct {
        return Some("ram");
    }
    if metrics.cpu_pct >= cfg.slowdown_cpu_pct {
        return Some("cpu");
    }
    if metrics.gpu_pct.is_some_and(|g| g >= 95.0) {
        return Some("gpu");
    }
    if metrics.disk_read_kb_s + metrics.disk_write_kb_s >= 50_000.0 {
        return Some("disk");
    }
    None
}

pub fn is_browser_exe(exe: &str) -> bool {
    matches!(
        exe.trim().to_ascii_lowercase().as_str(),
        "brave.exe" | "chrome.exe" | "msedge.exe" | "firefox.exe" | "vivaldi.exe" | "opera.exe"
    )
}

fn build_system_sample(
    now_wall_ms: i64,
    tz_offset_secs: i32,
    metrics: &SystemSnapshot,
    slowdown: bool,
    slowdown_reason: Option<&'static str>,
    audio_app: Option<&str>,
    include_procs: bool,
    procs_override: Option<&[TopProcess]>,
) -> PendingEvent {
    let mut metadata = Map::new();
    metadata.insert("cpu_pct".to_owned(), json!(round2(metrics.cpu_pct)));
    metadata.insert("ram_used_mb".to_owned(), json!(round2(metrics.ram_used_mb)));
    metadata.insert("ram_total_mb".to_owned(), json!(round2(metrics.ram_total_mb)));
    metadata.insert(
        "disk_read_kb_s".to_owned(),
        json!(round2(metrics.disk_read_kb_s)),
    );
    metadata.insert(
        "disk_write_kb_s".to_owned(),
        json!(round2(metrics.disk_write_kb_s)),
    );
    if let Some(temp) = metrics.temp_c {
        metadata.insert("temp_c".to_owned(), json!(round2(temp)));
    }
    if let Some(gpu_pct) = metrics.gpu_pct {
        metadata.insert("gpu_pct".to_owned(), json!(round2(gpu_pct)));
    }
    if let Some(gpu_temp) = metrics.gpu_temp_c {
        metadata.insert("gpu_temp_c".to_owned(), json!(round2(gpu_temp)));
    }
    metadata.insert("slowdown".to_owned(), json!(slowdown));
    if let Some(reason) = slowdown_reason {
        metadata.insert("slowdown_reason".to_owned(), json!(reason));
    }
    if metrics.docked {
        metadata.insert("docked".to_owned(), json!(true));
    }
    metadata.insert("agent_cpu_pct".to_owned(), json!(round2(metrics.agent_cpu_pct)));
    metadata.insert("agent_ram_mb".to_owned(), json!(round2(metrics.agent_ram_mb)));
    metadata.insert("net_rx_kb_s".to_owned(), json!(round2(metrics.net_rx_kb_s)));
    metadata.insert("net_tx_kb_s".to_owned(), json!(round2(metrics.net_tx_kb_s)));
    if let Some(df) = metrics.disk_free_pct {
        metadata.insert("disk_free_pct".to_owned(), json!(round2(df)));
    }
    if let Some(pct) = metrics.battery_pct {
        metadata.insert("battery_pct".to_owned(), json!(pct));
    }
    if let Some(ac) = metrics.on_ac_power {
        metadata.insert("on_ac_power".to_owned(), json!(ac));
    }
    if metrics.audio_playing {
        metadata.insert("audio_playing".to_owned(), json!(true));
    }
    if metrics.mic_in_use {
        metadata.insert("mic_in_use".to_owned(), json!(true));
    }
    if let Some(app) = audio_app {
        metadata.insert("audio_app".to_owned(), json!(app));
    }

    let top_procs = procs_override.unwrap_or(&metrics.top_processes);
    if include_procs && !top_procs.is_empty() {
        let procs: Vec<Value> = top_procs
            .iter()
            .take(telemetry_core::MAX_TOP_PROCESSES)
            .map(|p| {
                json!({
                    "name": p.name,
                    "cpu_pct": round2(p.cpu_pct),
                    "ram_mb": round2(p.ram_mb),
                })
            })
            .collect();
        metadata.insert("top_processes".to_owned(), Value::Array(procs));
    }

    PendingEvent {
        source: "laptop".to_owned(),
        kind: "system_sample".to_owned(),
        start_utc_ms: now_wall_ms,
        end_utc_ms: now_wall_ms,
        tz_offset_secs,
        value: Some(round2(metrics.cpu_pct)),
        metadata,
    }
}

fn lifecycle_event(
    state: LifecycleState,
    now_wall_ms: i64,
    tz_offset_secs: i32,
    reason: Option<&str>,
    agent_version: Option<&str>,
    previous_exit: Option<&str>,
) -> PendingEvent {
    let mut metadata = Map::new();
    metadata.insert("state".to_owned(), json!(state.as_str()));
    if let Some(r) = reason {
        if let Some(secs_str) = r.strip_prefix("gap_secs:")
            && let Ok(secs) = secs_str.parse::<i64>()
        {
            metadata.insert("gap_secs".to_owned(), json!(secs));
        } else {
            metadata.insert("reason".to_owned(), json!(r));
        }
    }
    if let Some(ver) = agent_version {
        metadata.insert("agent_version".to_owned(), json!(ver));
    }
    if let Some(prev) = previous_exit {
        metadata.insert("previous_exit".to_owned(), json!(prev));
    }

    PendingEvent {
        source: "laptop".to_owned(),
        kind: "device_lifecycle".to_owned(),
        start_utc_ms: now_wall_ms,
        end_utc_ms: now_wall_ms,
        tz_offset_secs,
        value: None,
        metadata,
    }
}

fn round2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_metrics(cpu_pct: f64) -> SystemSnapshot {
        SystemSnapshot {
            cpu_pct,
            ram_used_mb: 8000.0,
            ram_total_mb: 16000.0,
            disk_read_kb_s: 12.0,
            disk_write_kb_s: 4.0,
            temp_c: Some(60.0),
            top_processes: vec![TopProcess {
                name: "code.exe".to_owned(),
                cpu_pct: 15.0,
                ram_mb: 450.0,
            }],
            agent_cpu_pct: 0.12,
            agent_ram_mb: 18.5,
            ..Default::default()
        }
    }

    #[test]
    fn merges_60s_chunks_with_shared_session_id_and_closes_at_suspend_time() {
        let mut tracker = ActivityTracker::new(SamplerConfig::default());

        // Start in code.exe at t=100_000
        let ev0 = tracker.on_tick(TickInput {
            now_wall_ms: 100_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(20.0),
        });
        assert_eq!(ev0.len(), 1); // initial system_sample only
        assert_eq!(ev0[0].kind, "system_sample");
        assert!(ev0[0].metadata.get("top_processes").is_none()); // normal sample skips top_processes

        // 60s later (normal monotonic progression) -> flushes first merged chunk with closed_reason = "flush"
        let ev60 = tracker.on_tick(TickInput {
            now_wall_ms: 160_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 60_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(22.0),
        });
        let focus_flush = ev60.iter().find(|e| e.kind == "app_focus").unwrap();
        assert_eq!(focus_flush.start_utc_ms, 100_000);
        assert_eq!(focus_flush.end_utc_ms, 160_000);
        assert_eq!(focus_flush.metadata["closed_reason"], "flush");
        let sid = focus_flush.metadata["session_id"].as_str().unwrap().to_owned();

        // Next active tick at 165_000, then laptop suspends for 1 hour (wall jumps 3_605_000ms while mono=5_000ms).
        let _ = tracker.on_tick(TickInput {
            now_wall_ms: 165_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(18.0),
        });

        let ev_resume = tracker.on_tick(TickInput {
            now_wall_ms: 3_770_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(25.0),
        });

        // Open session must close at 165_000 (suspend time), NOT 3_770_000 (resume time),
        // and share the same session_id!
        let closed = ev_resume.iter().find(|e| e.kind == "app_focus").unwrap();
        assert_eq!(closed.start_utc_ms, 160_000);
        assert_eq!(closed.end_utc_ms, 165_000);
        assert_eq!(closed.metadata["closed_reason"], "suspend");
        assert_eq!(closed.metadata["session_id"], sid);

        let suspend_ev = ev_resume
            .iter()
            .find(|e| e.kind == "device_lifecycle" && e.metadata["state"] == "suspend")
            .unwrap();
        assert_eq!(suspend_ev.start_utc_ms, 165_000);

        let resume_ev = ev_resume
            .iter()
            .find(|e| e.kind == "device_lifecycle" && e.metadata["state"] == "resume")
            .unwrap();
        assert_eq!(resume_ev.start_utc_ms, 3_770_000);
    }

    #[test]
    fn closes_session_on_lock_and_idle_and_includes_top_processes_on_slowdown() {
        let mut tracker = ActivityTracker::new(SamplerConfig::default());

        let _ = tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("firefox.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(10.0),
        });

        // Lock screen triggers immediate close at lock time + slowdown sample includes top_processes.
        let evs = tracker.on_tick(TickInput {
            now_wall_ms: 15_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("firefox.exe".to_owned()),
            idle_ms: 0,
            is_locked: true,
            metrics: base_metrics(92.0),
        });
        let focus = evs.iter().find(|e| e.kind == "app_focus").unwrap();
        assert_eq!(focus.end_utc_ms, 15_000);
        assert_eq!(focus.metadata["closed_reason"], "lock");

        let sys = evs.iter().find(|e| e.kind == "system_sample").unwrap();
        assert_eq!(sys.metadata["slowdown"], true);
        assert!(sys.metadata.get("top_processes").is_some());
        assert_eq!(sys.metadata["agent_cpu_pct"], 0.12);
        // Validate every generated event passes telemetry-core's strict allow-list!
        for (i, ev) in evs.iter().enumerate() {
            assert!(
                ev.into_ingest_event(i as i64 + 1).validate().is_ok(),
                "generated event failed core allow-list: {ev:?}"
            );
        }
    }

    #[test]
    fn power_notifications_close_session_at_suspend_and_dedup_resume_even_without_clock_jump() {
        let mut tracker = ActivityTracker::new(SamplerConfig::default());

        let _ = tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(15.0),
        });

        // OS sends PBT_APMSUSPEND at t=25_000 (while QPC/Instant might not freeze on Hibernate).
        let susp_evs = tracker.on_power_event(PowerEvent::Suspend {
            wall_ms: 25_000,
            tz_offset_secs: 19800,
        });
        assert_eq!(susp_evs.len(), 2);
        assert_eq!(susp_evs[0].kind, "app_focus");
        assert_eq!(susp_evs[0].end_utc_ms, 25_000);
        assert_eq!(susp_evs[0].metadata["closed_reason"], "suspend");
        assert_eq!(susp_evs[1].kind, "device_lifecycle");
        assert_eq!(susp_evs[1].metadata["state"], "suspend");

        // Resume at t=125_000 (100s later), fired twice (APMRESUMEAUTOMATIC + APMRESUMESUSPEND).
        let r1 = tracker.on_power_event(PowerEvent::Resume {
            wall_ms: 125_000,
            tz_offset_secs: 19800,
        });
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].metadata["state"], "resume");
        assert_eq!(r1[0].metadata["gap_secs"], 100);

        let r2 = tracker.on_power_event(PowerEvent::Resume {
            wall_ms: 125_100,
            tz_offset_secs: 19800,
        });
        assert!(r2.is_empty());

        // Subsequent tick even with mono_elapsed == wall_delta must NOT double-emit suspend/resume.
        let post = tracker.on_tick(TickInput {
            now_wall_ms: 130_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 120_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(20.0),
        });
        assert!(!post.iter().any(|e| e.kind == "device_lifecycle"));
    }

    #[test]
    fn handles_shutdown_restart_logoff_cancelled_shutdown_unclean_exit_and_clock_correction() {
        let mut tracker = ActivityTracker::new(SamplerConfig::default());

        // Start in brave.exe at t=10_000
        let _ = tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(15.0),
        });

        // 1. Cancelled shutdown (WM_ENDSESSION wParam=FALSE) must leave open session untouched!
        let cancelled = tracker.on_power_event(PowerEvent::EndSessionCancelled);
        assert!(cancelled.is_empty());

        // 2. OS Shutdown (WM_ENDSESSION wParam=TRUE, is_logoff=false) closes brave.exe as shutdown
        //    and emits device_lifecycle state=shutdown.
        let shut = tracker.on_power_event(PowerEvent::SessionEnding {
            wall_ms: 40_000,
            tz_offset_secs: 19800,
            is_logoff: false,
            ack: None,
        });
        assert_eq!(shut.len(), 2);
        assert_eq!(shut[0].kind, "app_focus");
        assert_eq!(shut[0].metadata["closed_reason"], "shutdown");
        assert_eq!(shut[1].kind, "device_lifecycle");
        assert_eq!(shut[1].metadata["state"], "shutdown");
        assert_eq!(shut[1].metadata["reason"], "os_shutdown");

        // 3. Logoff (WM_ENDSESSION wParam=TRUE, is_logoff=true) closes session as logoff + agent_stop.
        let _ = tracker.on_tick(TickInput {
            now_wall_ms: 50_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(15.0),
        });
        let logoff = tracker.on_power_event(PowerEvent::SessionEnding {
            wall_ms: 60_000,
            tz_offset_secs: 19800,
            is_logoff: true,
            ack: None,
        });
        assert_eq!(logoff.len(), 2);
        assert_eq!(logoff[0].metadata["closed_reason"], "logoff");
        assert_eq!(logoff[1].metadata["state"], "agent_stop");
        assert_eq!(logoff[1].metadata["reason"], "logoff");

        // 4. Restart: uptime reset (25_000 < prev 500_000) -> emits boot + clean agent_start.
        let clean_prior = PriorAgentState {
            is_first_run: false,
            previous_clean_exit: true,
            previous_uptime_ms: Some(500_000),
            previous_wall_ms: Some(1_000_000),
        };
        let restart_evs = tracker.startup_events(1_200_000, 19800, 25_000, Some(&clean_prior));
        assert_eq!(restart_evs.len(), 2);
        assert_eq!(restart_evs[0].metadata["state"], "boot");
        assert_eq!(restart_evs[0].start_utc_ms, 1_175_000);
        assert_eq!(restart_evs[1].metadata["state"], "agent_start");
        assert!(restart_evs[1].metadata.get("previous_exit").is_none());

        // 5. Unclean exit (previous_clean_exit = false) -> agent_start sets previous_exit: "unclean",
        //    and with clock correction (+120s NTP shift without reboot, uptime >= prev_uptime), NO false boot!
        let unclean_ntp_prior = PriorAgentState {
            is_first_run: false,
            previous_clean_exit: false,
            previous_uptime_ms: Some(500_000),
            previous_wall_ms: Some(1_000_000),
        };
        let ntp_evs = tracker.startup_events(1_125_000, 19800, 505_000, Some(&unclean_ntp_prior));
        assert_eq!(ntp_evs.len(), 1); // NO false boot!
        assert_eq!(ntp_evs[0].metadata["state"], "agent_start");
        assert_eq!(ntp_evs[0].metadata["previous_exit"], "unclean");

        // Backward NTP shift (-300s) also does NOT emit a false boot.
        let backward_ntp = tracker.startup_events(700_000, 19800, 505_000, Some(&clean_prior));
        assert_eq!(backward_ntp.len(), 1);
        assert_eq!(backward_ntp[0].metadata["state"], "agent_start");

        // Hibernate + agent restart (uptime jumped +1_000_000 across hibernate, no reboot) -> NO false boot.
        let hib_evs = tracker.startup_events(2_000_000, 19800, 1_500_000, Some(&clean_prior));
        assert_eq!(hib_evs.len(), 1);
        assert_eq!(hib_evs[0].metadata["state"], "agent_start");

        // Validate every generated lifecycle event passes telemetry-core allow-list.
        for (idx, ev) in shut
            .iter()
            .chain(logoff.iter())
            .chain(restart_evs.iter())
            .chain(ntp_evs.iter())
            .enumerate()
        {
            assert!(
                ev.into_ingest_event(idx as i64 + 1).validate().is_ok(),
                "failed allow-list: {ev:?}"
            );
        }
    }

    #[test]
    fn display_off_never_emits_suspend_and_early_wake_tick_defers_until_resume() {
        let mut tracker = ActivityTracker::new(SamplerConfig::default());

        let _ = tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(15.0),
        });

        // 1. DisplayOff (screen powers off while music keeps playing) closes app_focus as idle
        //    and MUST NOT emit device_lifecycle suspend; system_sample continues every 15s!
        let disp_off = tracker.on_power_event(PowerEvent::DisplayOff { wall_ms: 20_000 });
        assert_eq!(disp_off.len(), 1);
        assert_eq!(disp_off[0].kind, "app_focus");
        assert_eq!(disp_off[0].metadata["closed_reason"], "idle");
        assert!(!disp_off.iter().any(|e| e.kind == "device_lifecycle"));

        let while_off = tracker.on_tick(TickInput {
            now_wall_ms: 35_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 15_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 15_000,
            is_locked: false,
            metrics: base_metrics(12.0),
        });
        assert!(while_off.iter().any(|e| e.kind == "system_sample"));
        assert!(!while_off.iter().any(|e| e.kind == "device_lifecycle"));

        let _ = tracker.on_power_event(PowerEvent::DisplayOn);

        // 2. Real suspend followed by an early tick 2s before PBT_APMRESUMEAUTOMATIC arrives:
        //    tick is deferred so no system_sample fires BEFORE `resume`.
        let susp = tracker.on_power_event(PowerEvent::Suspend {
            wall_ms: 50_000,
            tz_offset_secs: 19800,
        });
        assert_eq!(susp[0].metadata["state"], "suspend");

        let early_wake_tick = tracker.on_tick(TickInput {
            now_wall_ms: 150_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 100_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(80.0),
        });
        assert!(
            early_wake_tick.is_empty(),
            "tick right before resume notification must defer instead of punching a sample hole"
        );

        let resume = tracker.on_power_event(PowerEvent::Resume {
            wall_ms: 152_000,
            tz_offset_secs: 19800,
        });
        assert_eq!(resume.len(), 1);
        assert_eq!(resume[0].metadata["state"], "resume");
        assert_eq!(resume[0].metadata["gap_secs"], 102);

        let after_resume = tracker.on_tick(TickInput {
            now_wall_ms: 157_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(20.0),
        });
        assert!(after_resume.iter().any(|e| e.kind == "system_sample"));
    }

    #[test]
    fn suppresses_slowdown_for_60s_after_resume_then_re_enables() {
        let mut tracker = ActivityTracker::new(SamplerConfig::default());

        let _ = tracker.on_power_event(PowerEvent::Suspend {
            wall_ms: 10_000,
            tz_offset_secs: 19800,
        });
        let _ = tracker.on_power_event(PowerEvent::Resume {
            wall_ms: 100_000,
            tz_offset_secs: 19800,
        });

        let mut wake_spike = base_metrics(100.0);
        wake_spike.top_processes = vec![TopProcess {
            name: "System".to_owned(),
            cpu_pct: 50.0,
            ram_mb: 100.0,
        }];

        // +15s after resume (inside 60s grace window): CPU 100% still emits normal sample cleanly,
        // but slowdown MUST be suppressed (`slowdown: false`, no premature 5s spam before 15s cadence).
        let t_5s = tracker.on_tick(TickInput {
            now_wall_ms: 105_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: wake_spike.clone(),
        });
        let samp_5s = t_5s.iter().find(|e| e.kind == "system_sample").unwrap();
        assert_eq!(samp_5s.metadata["slowdown"], false);
        assert_eq!(samp_5s.metadata["cpu_pct"], 100.0);

        // +5s later (110s, inside 15s cadence): no extra slowdown sample emitted during grace!
        let t_10s = tracker.on_tick(TickInput {
            now_wall_ms: 110_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: wake_spike.clone(),
        });
        assert!(!t_10s.iter().any(|e| e.kind == "system_sample"));

        // +60s after resume (160_000 >= 100_000 + 60_000): grace expired, real CPU slowdown triggers!
        let t_60s = tracker.on_tick(TickInput {
            now_wall_ms: 160_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 50_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: wake_spike,
        });
        let samp_60s = t_60s.iter().find(|e| e.kind == "system_sample").unwrap();
        assert_eq!(samp_60s.metadata["slowdown"], true);
        assert!(samp_60s.metadata.get("top_processes").is_some());
    }

    #[test]
    fn ignore_list_redacts_or_omits_apps_and_pause_transitions_cleanly() {
        // 1. IgnoreMode::Private stores ignored app and top_processes entries as "(private)"
        let mut tracker = ActivityTracker::new(SamplerConfig {
            ignored_apps: vec!["KeePassXC.exe".to_owned(), "secret.exe".to_owned()],
            ignore_mode: IgnoreMode::Private,
            ..SamplerConfig::default()
        });

        let mut hot = base_metrics(95.0);
        hot.top_processes = vec![
            TopProcess {
                name: "keepassxc.exe".to_owned(),
                cpu_pct: 12.0,
                ram_mb: 60.0,
            },
            TopProcess {
                name: "code.exe".to_owned(),
                cpu_pct: 5.0,
                ram_mb: 200.0,
            },
        ];

        let t1 = tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("keepassxc.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: hot.clone(),
        });
        let procs = t1[0].metadata["top_processes"].as_array().unwrap();
        assert_eq!(procs[0]["name"], "(private)");
        assert_eq!(procs[1]["name"], "code.exe");

        // Switching from ignored keepassxc.exe to secret.exe stays merged as "(private)".
        let t2 = tracker.on_tick(TickInput {
            now_wall_ms: 15_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("secret.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(10.0),
        });
        assert!(!t2.iter().any(|e| e.kind == "app_focus"));

        // Pause closes open "(private)" app_focus cleanly with reason="pause" + agent_stop("paused")
        let paused = tracker.flush_pause(25_000, 19800);
        assert_eq!(paused.len(), 2);
        assert_eq!(paused[0].kind, "app_focus");
        assert_eq!(paused[0].metadata["app"], "(private)");
        assert_eq!(paused[0].metadata["closed_reason"], "pause");
        assert_eq!(paused[1].kind, "device_lifecycle");
        assert_eq!(paused[1].metadata["state"], "agent_stop");
        assert_eq!(paused[1].metadata["reason"], "paused");
        for (idx, ev) in paused.iter().enumerate() {
            assert!(ev.into_ingest_event(idx as i64 + 1).validate().is_ok());
        }

        // Resuming after a long pause emits agent_start("resumed") and no false clock_jump suspend!
        let resumed = tracker.resume_from_pause(600_000, 19800);
        assert_eq!(resumed.metadata["state"], "agent_start");
        assert_eq!(resumed.metadata["reason"], "resumed");
        assert!(resumed.into_ingest_event(1).validate().is_ok());

        let post_resume = tracker.on_tick(TickInput {
            now_wall_ms: 605_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("code.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: base_metrics(10.0),
        });
        assert!(!post_resume.iter().any(|e| e.kind == "device_lifecycle"));

        // 2. IgnoreMode::Omit omits ignored app completely (neither "(private)" nor top_processes entry)
        tracker.set_ignored_apps(vec!["KeePassXC.exe".to_owned()], IgnoreMode::Omit);
        let omit_tick = tracker.on_tick(TickInput {
            now_wall_ms: 610_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("KeePassXC.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: hot,
        });
        let closed_code = omit_tick.iter().find(|e| e.kind == "app_focus").unwrap();
        assert_eq!(closed_code.metadata["app"], "code.exe");
        let omit_samp = omit_tick.iter().find(|e| e.kind == "system_sample").unwrap();
        let omit_procs = omit_samp.metadata["top_processes"].as_array().unwrap();
        assert_eq!(omit_procs.len(), 1);
        assert_eq!(omit_procs[0]["name"], "code.exe");

        let end = tracker.flush_shutdown(620_000, 19800);
        assert_eq!(end.len(), 1); // Only agent_stop; KeePassXC.exe was omitted!
        assert_eq!(end[0].metadata["state"], "agent_stop");
    }

    #[test]
    fn audio_idle_suppression_is_opt_in_and_capped_while_mic_guards_call() {
        // Default config: `audio_playing` alone does NOT suppress idle (only `mic_in_use` does).
        let mut default_tracker = ActivityTracker::new(SamplerConfig::default());
        let mut audio_only = base_metrics(20.0);
        audio_only.audio_playing = true;
        audio_only.mic_in_use = false;

        let _ = default_tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("spotify.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: audio_only.clone(),
        });
        let closed_default = default_tracker.on_tick(TickInput {
            now_wall_ms: 20_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("spotify.exe".to_owned()),
            idle_ms: 150_000,
            is_locked: false,
            metrics: audio_only.clone(),
        });
        assert!(closed_default.iter().any(|e| {
            e.kind == "app_focus" && e.metadata["closed_reason"] == "idle"
        }));

        // Opted-in audio idle suppression (`suppress_idle_on_audio = true`) holds up to max_audio_idle_ms,
        // then still closes once the cap is exceeded.
        let mut opt_in_tracker = ActivityTracker::new(SamplerConfig {
            suppress_idle_on_audio: true,
            max_audio_idle_ms: 1_800_000, // 30m cap
            ..SamplerConfig::default()
        });
        let mut active_media = base_metrics(22.0);
        active_media.net_rx_kb_s = 128.4;
        active_media.net_tx_kb_s = 14.2;
        active_media.disk_free_pct = Some(38.5);
        active_media.battery_pct = Some(86);
        active_media.on_ac_power = Some(true);
        active_media.audio_playing = true;
        active_media.mic_in_use = false;

        // Tick 1: user active in brave.exe with input
        let ev1 = opt_in_tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: active_media.clone(),
        });
        let samp = ev1.iter().find(|e| e.kind == "system_sample").unwrap();
        assert!(samp.into_ingest_event(1).validate().is_ok());
        assert_eq!(samp.metadata["net_rx_kb_s"], 128.4);
        assert_eq!(samp.metadata["battery_pct"], 86);
        assert_eq!(samp.metadata["on_ac_power"], true);
        assert_eq!(samp.metadata["audio_playing"], true);
        assert!(samp.metadata.get("mic_in_use").is_none());
        assert_eq!(samp.metadata["disk_free_pct"], 38.5);

        // Tick 2: idle_ms exceeds 120s threshold, BUT audio_playing is opted in & < 30m cap -> stays open!
        let ev2 = opt_in_tracker.on_tick(TickInput {
            now_wall_ms: 20_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 150_000,
            is_locked: false,
            metrics: active_media.clone(),
        });
        assert!(!ev2.iter().any(|e| e.kind == "app_focus"));

        // Tick 3: idle_ms exceeds 30m cap -> closes cleanly even while audio_playing stays true.
        let ev3 = opt_in_tracker.on_tick(TickInput {
            now_wall_ms: 30_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("brave.exe".to_owned()),
            idle_ms: 1_800_000,
            is_locked: false,
            metrics: active_media,
        });
        let focus = ev3.iter().find(|e| e.kind == "app_focus").unwrap();
        assert!(focus.into_ingest_event(2).validate().is_ok());
        assert_eq!(focus.metadata["closed_reason"], "idle");
        assert_eq!(focus.metadata["audio_active"], true);
        assert!(focus.metadata.get("mic_active").is_none());
        assert_eq!(focus.metadata["input_active_secs"], 5);

        // Active mic continues protecting calls under default config.
        let mut mic_tracker = ActivityTracker::new(SamplerConfig::default());
        let mut mic_metrics = base_metrics(15.0);
        mic_metrics.mic_in_use = true;
        let _ = mic_tracker.on_tick(TickInput {
            now_wall_ms: 10_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("zoom.exe".to_owned()),
            idle_ms: 0,
            is_locked: false,
            metrics: mic_metrics.clone(),
        });
        let blocked_idle = mic_tracker.on_tick(TickInput {
            now_wall_ms: 20_000,
            tz_offset_secs: 19800,
            mono_elapsed_ms: 5_000,
            active_app: Some("zoom.exe".to_owned()),
            idle_ms: 200_000,
            is_locked: false,
            metrics: mic_metrics,
        });
        assert!(!blocked_idle.iter().any(|e| e.kind == "app_focus"));
    }

    #[test]
    fn phase4_slowdown_reason_audio_privacy_and_browser_domain() {
        let cfg = SamplerConfig::default();
        let mut temp_m = base_metrics(90.0);
        temp_m.temp_c = Some(88.0);
        assert_eq!(classify_slowdown_reason(&temp_m, &cfg), Some("temp"));

        let mut cpu_m = base_metrics(92.0);
        cpu_m.gpu_pct = Some(99.0);
        assert_eq!(classify_slowdown_reason(&cpu_m, &cfg), Some("cpu"));

        let mut gpu_m = base_metrics(25.0);
        gpu_m.gpu_pct = Some(97.0);
        assert_eq!(classify_slowdown_reason(&gpu_m, &cfg), Some("gpu"));

        // Privacy rule applies to audio_app and domain only attaches to browser exes.
        let mut tracker = ActivityTracker::new(SamplerConfig {
            ignored_apps: vec!["spotify.exe".to_owned()],
            ignore_mode: IgnoreMode::Private,
            ..SamplerConfig::default()
        });
        let mut m = base_metrics(15.0);
        m.audio_playing = true;
        m.audio_app = Some("spotify.exe".to_owned());
        m.docked = true;
        m.gpu_pct = Some(12.5);
        m.gpu_temp_c = Some(51.0);

        let ev1 = tracker.on_tick_with_domain(
            TickInput {
                now_wall_ms: 10_000,
                tz_offset_secs: 19800,
                mono_elapsed_ms: 5_000,
                active_app: Some("brave.exe".to_owned()),
                idle_ms: 0,
                is_locked: false,
                metrics: m.clone(),
            },
            Some("github.com"),
        );
        let sys = ev1.iter().find(|e| e.kind == "system_sample").unwrap();
        assert_eq!(sys.metadata["audio_app"], "(private)");
        assert_eq!(sys.metadata["docked"], true);
        assert_eq!(sys.metadata["gpu_pct"], 12.5);

        let ev2 = tracker.on_tick_with_domain(
            TickInput {
                now_wall_ms: 20_000,
                tz_offset_secs: 19800,
                mono_elapsed_ms: 5_000,
                active_app: Some("code.exe".to_owned()),
                idle_ms: 0,
                is_locked: false,
                metrics: m,
            },
            Some("github.com"),
        );
        let brave_focus = ev2.iter().find(|e| e.kind == "app_focus").unwrap();
        assert_eq!(brave_focus.metadata["app"], "brave.exe");
        assert_eq!(brave_focus.metadata["domain"], "github.com");
        assert_eq!(brave_focus.metadata["audio_app"], "(private)");

        let ev3 = tracker.flush_shutdown(30_000, 19800);
        let code_focus = ev3.iter().find(|e| e.kind == "app_focus").unwrap();
        assert_eq!(code_focus.metadata["app"], "code.exe");
        assert!(code_focus.metadata.get("domain").is_none());
    }
}
