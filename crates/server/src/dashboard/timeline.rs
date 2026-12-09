use maud::{Markup, html};
use serde_json::Value;

use crate::queries::{self, DeviceView, EventQuery, GapKind, MergedEvent, TimelineItem};

use super::{format_duration, format_local_time};

pub(super) fn render_timeline_tab(
    sources: &[String],
    devices: &[DeviceView],
    filter: &EventQuery,
    timeline_items: &[TimelineItem],
    raw_count: usize,
) -> Markup {
    let selected_source = filter.clean_source().unwrap_or("");
    let selected_device = filter.clean_device().unwrap_or("");
    let selected_limit = filter.clamped_limit();

    html! {
        form class="filters-card"
            hx-get="/partials/events"
            hx-target="#events-list"
            hx-trigger="change, submit"
        {
            label {
                "Source"
                select name="source" {
                    option value="" selected[selected_source.is_empty()] { "All sources" }
                    @for src in sources {
                        option value=(src) selected[selected_source == src] { (src) }
                    }
                }
            }

            label {
                "Device"
                select name="device" {
                    option value="" selected[selected_device.is_empty()] { "All devices" }
                    @for dev in devices {
                        option value=(dev.name) selected[selected_device == dev.name || selected_device == dev.id] {
                            (dev.name) " (" (dev.kind) ")"
                        }
                    }
                }
            }

            label {
                "Limit"
                select name="limit" {
                    @for opt in [50_i64, 100, 200, 500] {
                        option value=(opt) selected[selected_limit == opt] { (opt) }
                    }
                }
            }

            button type="submit" { "Refresh" }
        }

        div id="events-list" {
            (render_timeline_list(timeline_items, raw_count))
        }
    }
}

pub(super) fn render_timeline_list(items: &[TimelineItem], raw_count: usize) -> Markup {
    html! {
        div class="meta-bar" {
            "Showing " (items.len()) " timeline item(s) merged from " (raw_count) " stored event(s), newest first."
        }
        @if items.is_empty() {
            div class="empty" {
                "No events match the current filter. Connect a device or clear filters."
            }
        } @else {
            div class="event-list" {
                @for item in items {
                    @match item {
                        TimelineItem::Event(merged) => (render_event_card(merged)),
                        TimelineItem::Gap { kind, device_name, start_utc_ms, end_utc_ms, tz_offset_secs } => {
                            (render_gap_card(*kind, device_name, *start_utc_ms, *end_utc_ms, *tz_offset_secs))
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn render_gap_card(
    kind: GapKind,
    device_name: &str,
    start_utc_ms: i64,
    end_utc_ms: i64,
    tz_offset_secs: i32,
) -> Markup {
    let dur = format_duration(end_utc_ms.saturating_sub(start_utc_ms));
    let start_str = format_local_time(start_utc_ms, tz_offset_secs);
    let end_str = format_local_time(end_utc_ms, tz_offset_secs);
    let (class_name, pill_cls, title, badge) = match kind {
        GapKind::DeviceAsleepOrOff => (
            "gap-card",
            "pill",
            format!("{device_name} asleep / powered off ({dur})"),
            "asleep/off",
        ),
        GapKind::PhoneStandby => (
            "gap-card",
            "pill",
            format!("{device_name} standby ({dur})"),
            "standby",
        ),
        GapKind::Paused => (
            "gap-card",
            "pill pill-sky",
            format!("{device_name} collection paused ({dur})"),
            "paused",
        ),
        GapKind::AgentStopped => (
            "gap-card",
            "pill pill-amber",
            format!("{device_name} collector stopped ({dur})"),
            "stopped",
        ),
        GapKind::Unexplained => (
            "gap-card gap-unexplained",
            "pill pill-coral",
            format!("Unexplained gap on {device_name} ({dur})"),
            "unexplained gap",
        ),
    };

    html! {
        div class=(class_name) {
            div class="event-top" {
                div class="event-left" {
                    strong { (title) }
                    span class=(pill_cls) { (badge) }
                }
                div class="event-right" {
                    (start_str) " → " (end_str)
                }
            }
        }
    }
}

pub(super) fn render_event_card(merged: &MergedEvent) -> Markup {
    let ev = &merged.event;
    let local_time = format_local_time(merged.start_utc_ms, ev.tz_offset_secs);
    let duration_ms = merged.end_utc_ms.saturating_sub(merged.start_utc_ms);
    let has_skew = ev.clock_skew_flagged;
    let meta_pretty =
        serde_json::to_string_pretty(&ev.metadata).unwrap_or_else(|_| "{}".to_owned());

    let (title, pill_cls, quiet) = summarize_event(ev);

    html! {
        article class=(if quiet { "event-card event-card-quiet" } else { "event-card" }) {
            div class="event-top" {
                div class="event-left" {
                    span class="event-title" { (title) }
                    span class=(pill_cls) { (ev.kind) }
                    @if let Some(dev_name) = &ev.device_name {
                        span class="pill" { (dev_name) }
                    }
                    @if merged.segment_count > 1 {
                        span class="pill pill-sky" { (merged.segment_count) " merged" }
                    }
                    @if has_skew {
                        span class="pill pill-amber" { "future_timestamp" }
                    }
                }
                div class="event-right" {
                    @if duration_ms > 0 && ev.kind != "steps" {
                        strong style="color:var(--text)" { (format_duration(duration_ms)) }
                    }
                    span { (local_time) }
                }
            }

            @if let Some(sub) = event_subtitle(ev) {
                div class="event-sub" { (sub) }
            }

            details class="tech-details" {
                summary { "Technical details" }
                div class="event-sub" {
                    "source=" (ev.source)
                    " · id=" (ev.id)
                    @if let Some(seq) = ev.seq { " · seq=" (seq) }
                    @if let Some(epoch) = &ev.epoch { " · epoch=" (epoch) }
                    @if let Some(val) = ev.value { " · value=" (val) }
                }
                @if ev.metadata != Value::Object(Default::default()) {
                    pre class="json" { (meta_pretty) }
                }
            }
        }
    }
}

fn summarize_event(ev: &crate::queries::EventView) -> (String, &'static str, bool) {
    match ev.kind.as_str() {
        "listen" => {
            let track = ev.metadata.get("track_name").and_then(Value::as_str);
            let artist = ev.metadata.get("artist_name").and_then(Value::as_str);
            let label = match (track, artist) {
                (Some(t), Some(a)) => format!("{t} — {a}"),
                _ => "Music listen".to_owned(),
            };
            (label, "pill pill-slate", false)
        }
        "screen_session" => {
            let app = ev.metadata.get("app").and_then(Value::as_str);
            let pkg = ev.metadata.get("package").and_then(Value::as_str);
            let label = match (app, pkg) {
                (Some("(private)"), _) | (_, Some("(private)")) => "(private) app".to_owned(),
                (Some(a), Some(p)) if !a.eq_ignore_ascii_case(p) => format!("{a} ({p})"),
                (Some(a), _) => a.to_owned(),
                (None, Some(p)) => p.to_owned(),
                _ => "Phone session".to_owned(),
            };
            (label, "pill pill-slate", false)
        }
        "app_focus" => {
            let app = ev
                .metadata
                .get("app")
                .and_then(Value::as_str)
                .unwrap_or("Laptop focus");
            let cat = queries::classify_laptop_app(app);
            (format!("{app} [{cat}]"), "pill pill-accent", false)
        }
        "steps" => {
            let count = ev.value.unwrap_or(0.0).round() as i64;
            let origin = ev
                .metadata
                .get("origin_package")
                .and_then(Value::as_str)
                .unwrap_or("health.connect");
            (format!("{count} steps ({origin})"), "pill pill-sky", false)
        }
        "notification_summary" => {
            let pkg = ev
                .metadata
                .get("app")
                .and_then(Value::as_str)
                .or_else(|| ev.metadata.get("package").and_then(Value::as_str))
                .unwrap_or("app");
            let count = ev
                .metadata
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| ev.value.unwrap_or(0.0).round() as u64);
            (
                format!("{count} notification(s) · {pkg}"),
                "pill pill-slate",
                true,
            )
        }
        "battery_sample" => {
            let pct = ev
                .metadata
                .get("battery_pct")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| ev.value.unwrap_or(0.0).round() as i64);
            let chg = ev
                .metadata
                .get("is_charging")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let src = ev
                .metadata
                .get("charge_source")
                .and_then(Value::as_str)
                .unwrap_or("battery");
            (
                format!(
                    "Phone battery {pct}%{}",
                    if chg {
                        format!(" (charging · {src})")
                    } else {
                        String::new()
                    }
                ),
                "pill pill-accent",
                true,
            )
        }
        "device_lifecycle" => {
            let state = ev
                .metadata
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("lifecycle");
            (format!("Lifecycle: {state}"), "pill", true)
        }
        "screen_state" => {
            let state = ev
                .metadata
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("screen");
            (format!("Screen {state}"), "pill", true)
        }
        "usage_checkpoint" => ("Usage checkpoint".to_owned(), "pill", true),
        "system_sample" => {
            let cpu = ev.metadata.get("cpu_pct").and_then(Value::as_f64);
            let temp = ev.metadata.get("temp_c").and_then(Value::as_f64);
            let slow = ev
                .metadata
                .get("slowdown")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut summary = match (cpu, temp) {
                (Some(c), Some(t)) => format!("System sample · CPU {c:.1}% · {t:.0}°C"),
                (Some(c), None) => format!("System sample · CPU {c:.1}%"),
                _ => "System sample".to_owned(),
            };
            if let (Some(rx), Some(tx)) = (
                ev.metadata.get("net_rx_kb_s").and_then(Value::as_f64),
                ev.metadata.get("net_tx_kb_s").and_then(Value::as_f64),
            ) && (rx >= 1.0 || tx >= 1.0)
            {
                summary.push_str(&format!(" · {}", format_net_rate(rx, tx)));
            }
            let pill = if slow { "pill pill-amber" } else { "pill" };
            (summary, pill, !slow)
        }
        _ => (format!("{} · {}", ev.source, ev.kind), "pill", false),
    }
}

fn format_rate_kb_s(kb_s: f64) -> String {
    if kb_s >= 1024.0 {
        format!("{:.1} MB/s", kb_s / 1024.0)
    } else {
        format!("{:.0} KB/s", kb_s)
    }
}

pub(super) fn format_net_rate(rx_kb_s: f64, tx_kb_s: f64) -> String {
    format!(
        "RX {} · TX {}",
        format_rate_kb_s(rx_kb_s),
        format_rate_kb_s(tx_kb_s)
    )
}

fn event_subtitle(ev: &crate::queries::EventView) -> Option<String> {
    match ev.kind.as_str() {
        "listen" => ev
            .metadata
            .get("release_name")
            .and_then(Value::as_str)
            .map(|rel| format!("Album: {rel}")),
        "screen_session" => ev
            .metadata
            .get("closed_reason")
            .and_then(Value::as_str)
            .map(|r| format!("Closed via {r}")),
        "app_focus" => {
            let reason = ev
                .metadata
                .get("closed_reason")
                .and_then(Value::as_str)
                .unwrap_or("focus");
            let mut parts = vec![format!("Closed via {reason}")];
            if let Some(inp) = ev.metadata.get("input_active_secs").and_then(Value::as_u64)
                && inp > 0
            {
                parts.push(format!("input {inp}s"));
            }
            if ev.metadata.get("audio_active").and_then(Value::as_bool) == Some(true) {
                parts.push("audio".to_owned());
            }
            if ev.metadata.get("mic_active").and_then(Value::as_bool) == Some(true) {
                parts.push("mic".to_owned());
            }
            Some(parts.join(" · "))
        }
        _ => None,
    }
}
