use maud::{Markup, html};

use crate::{
    dashboard::{format_duration, format_local_time},
    queries::{DayInsights, SwimLane},
};

/// Generates an Oura-style plain-language narrative summarizing rest, focus, phone screen, steps, and doomscroll load.
pub fn build_daily_narrative(
    insights: &DayInsights,
    doom_sessions_count: usize,
    doom_total_secs: i64,
) -> String {
    let mut clauses = Vec::new();

    if insights.sleep_secs > 0 {
        clauses.push(format!(
            "rested ~{}",
            format_duration(insights.sleep_secs * 1000)
        ));
    }
    if insights.laptop_focus_secs > 0 {
        let top_cat = insights
            .laptop_categories
            .first()
            .map(|c| format!(" (led by {})", c.category))
            .unwrap_or_default();
        clauses.push(format!(
            "logged {} on laptop{}",
            format_duration(insights.laptop_focus_secs * 1000),
            top_cat
        ));
    }
    if insights.phone_screen_secs > 0 {
        clauses.push(format!(
            "spent {} on phone",
            format_duration(insights.phone_screen_secs * 1000)
        ));
    }
    if insights.steps_day > 0 {
        clauses.push(format!("walked {} steps", insights.steps_day));
    }

    let base = if clauses.is_empty() {
        format!("Quiet window on {} — waiting for laptop or phone activity.", insights.day)
    } else {
        format!("On {}, you {}.", insights.day, clauses.join(", "))
    };

    if doom_sessions_count > 0 {
        format!(
            "{base} Note: {doom_sessions_count} continuous feed stretch ({}) detected.",
            format_duration(doom_total_secs * 1000)
        )
    } else if insights.phone_screen_secs > 0 || insights.laptop_focus_secs > 0 {
        format!("{base} Zero continuous doomscroll spikes.")
    } else {
        base
    }
}

/// Renders a compact 7-day vertical rounded-bar sparkline inline SVG for KPI cards.
pub fn render_7d_bars_svg(values: &[i64], day_labels: &[String], accent: &str, empty_accent: &str) -> Markup {
    let n = values.len().max(1);
    let max_val = values.iter().copied().max().unwrap_or(0).max(1) as f64;
    let w = 136.0;
    let h = 34.0;
    let gap = 4.0;
    let bar_w = (w - gap * ((n - 1) as f64)) / (n as f64);

    html! {
        svg class="spark-svg" viewBox=(format!("0 0 {w} {h}")) role="img" aria-label="7-day trend" {
            @for (idx, val) in values.iter().enumerate() {
                @let frac = (*val as f64 / max_val).clamp(0.0, 1.0);
                @let bh = if *val <= 0 { 3.0 } else { (frac * (h - 6.0)).max(5.0) };
                @let x = (idx as f64) * (bar_w + gap);
                @let y = h - bh;
                @let is_last = idx + 1 == n;
                @let fill = if *val <= 0 {
                    empty_accent
                } else if is_last {
                    accent
                } else {
                    empty_accent
                };
                @let opacity = if *val <= 0 { "0.35" } else if is_last { "1" } else { "0.75" };
                @let lbl = day_labels.get(idx).map(String::as_str).unwrap_or("");
                rect x=(format!("{x:.1}")) y=(format!("{y:.1}"))
                     width=(format!("{bar_w:.1}")) height=(format!("{bh:.1}"))
                     rx="3" fill=(fill) fill-opacity=(opacity) {
                    title { (lbl) ": " (*val) }
                }
            }
        }
    }
}

/// Renders a clean SVG polyline sparkline (used for 24h CPU load or smooth trend curves).
#[allow(dead_code)]
pub fn render_polyline_svg(points: &[f64], stroke: &str, label: &str) -> Markup {
    let w = 320.0f64;
    let h = 64.0f64;
    if points.is_empty() {
        return html! {
            div class="muted-note" { "No samples recorded for this window yet." }
        };
    }

    let max_v = points.iter().copied().fold(10.0f64, f64::max).max(10.0);
    let len = points.len();
    let mut coords = Vec::with_capacity(len);
    for (idx, val) in points.iter().enumerate() {
        let x = if len == 1 {
            w / 2.0
        } else {
            (idx as f64 / (len - 1) as f64) * (w - 8.0) + 4.0
        };
        let y = (h - 6.0) - ((*val / max_v).clamp(0.0, 1.0) * (h - 14.0));
        coords.push(format!("{x:.1},{y:.1}"));
    }
    let poly_pts = coords.join(" ");
    let area_pts = format!(
        "4.0,{:.1} {} {:.1},{:.1}",
        h - 4.0,
        poly_pts,
        w - 4.0,
        h - 4.0
    );

    html! {
        svg class="line-svg" viewBox=(format!("0 0 {w} {h}")) preserveAspectRatio="none" role="img" aria-label=(label) {
            polygon points=(area_pts) fill=(stroke) fill-opacity="0.12" {}
            polyline points=(poly_pts) fill="none" stroke=(stroke) stroke-width="2" stroke-linecap="round" stroke-linejoin="round" {}
        }
    }
}

/// Renders an Oura-style multi-segment SVG donut ring for category shares.
pub fn render_category_donut(
    categories: &[(String, i64)],
    center_primary: &str,
    center_secondary: &str,
) -> Markup {
    let total: i64 = categories.iter().map(|(_, s)| *s).sum();
    let palette = ["#5eead4", "#7dd3fc", "#b794f4", "#f6ad55", "#94a3b8", "#64748b"];
    let r = 42.0f64;
    let c = 2.0 * std::f64::consts::PI * r;
    let mut offset = 0.0f64;

    html! {
        div class="donut-wrap" {
            svg class="donut-svg" viewBox="0 0 110 110" role="img" aria-label="Category share ring" {
                circle cx="55" cy="55" r=(r) fill="none" stroke="#1e2736" stroke-width="11" {}
                @if total > 0 {
                    @for (idx, (cat, secs)) in categories.iter().take(6).enumerate() {
                        @let dash = (*secs as f64 / total as f64) * c;
                        @let color = color_for_category(cat, palette[idx % palette.len()]);
                        @let dash_off = -offset;
                        circle cx="55" cy="55" r=(r) fill="none"
                               stroke=(color) stroke-width="11" stroke-linecap="butt"
                               stroke-dasharray=(format!("{dash:.2} {:.2}", (c - dash).max(0.0)))
                               stroke-dashoffset=(format!("{dash_off:.2}"))
                               transform="rotate(-90 55 55)" {
                            title { (cat) ": " (format_duration(*secs * 1000)) }
                        }
                        @let _ = { offset += dash; };
                    }
                }
                text x="55" y="52" text-anchor="middle" fill="#eef2f7" font-size="13" font-weight="650" { (center_primary) }
                text x="55" y="67" text-anchor="middle" fill="#8d99ae" font-size="8.5" { (center_secondary) }
            }
            div class="donut-legend" {
                @if categories.is_empty() {
                    div class="muted-note" { "No focus categories recorded for this day." }
                } @else {
                    @for (idx, (cat, secs)) in categories.iter().take(6).enumerate() {
                        @let pct = if total > 0 { ((*secs as f64 / total as f64) * 100.0).round() as i64 } else { 0 };
                        @let color = color_for_category(cat, palette[idx % palette.len()]);
                        div class="legend-row" {
                            span class="legend-left" {
                                span class="legend-dot" style=(format!("background:{color}")) {}
                                (cat)
                            }
                            span class="legend-right" {
                                (format_duration(*secs * 1000)) " · " (pct) "%"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Renders a 24-hour cross-device SVG swimlane aligning Rest/Sleep, Laptop Focus, Phone Screen, and Music Listens.
pub fn render_24h_swimlane(insights: &DayInsights, doom_packages: &[String]) -> Markup {
    let day_start = insights.day_start_utc_ms;
    let day_span = (insights.day_end_utc_ms - day_start).max(1) as f64;
    let label_w = 68.0f64;
    let plot_w = 692.0f64;
    let total_w = label_w + plot_w + 12.0;

    let pct_x = |ts: i64| -> f64 {
        let frac = ((ts - day_start) as f64 / day_span).clamp(0.0, 1.0);
        label_w + frac * plot_w
    };

    let has_calendar = insights.swimlane.iter().any(|b| b.lane == SwimLane::Calendar);
    let svg_h = if has_calendar { 166.0 } else { 134.0 };
    let grid_bottom = if has_calendar { 140.0 } else { 108.0 };
    let hour_y = if has_calendar { 157.0 } else { 125.0 };

    let lane_y = |lane: SwimLane| -> f64 {
        match lane {
            SwimLane::Rest => 18.0,
            SwimLane::Laptop => 50.0,
            SwimLane::Phone => 82.0,
            SwimLane::Calendar => 114.0,
        }
    };

    let now_line_x = if insights.is_today
        && insights.now_utc_ms >= day_start
        && insights.now_utc_ms <= insights.day_end_utc_ms
    {
        Some(pct_x(insights.now_utc_ms))
    } else {
        None
    };

    html! {
        div class="swimlane-card" {
            div class="section-head" {
                div {
                    span class="section-title" { "24-Hour Rhythm" }
                    span class="muted-inline" { "Rest, Laptop, Phone & Music aligned (" (insights.day) ")" }
                }
                div class="swim-legend" {
                    span class="leg-item" { span class="legend-dot" style="background:#4f46e5" {} "Rest/Sleep" }
                    span class="leg-item" { span class="legend-dot" style="background:#2563eb" {} "Dev" }
                    span class="leg-item" { span class="legend-dot" style="background:#0284c7" {} "Browser" }
                    span class="leg-item" { span class="legend-dot" style="background:#7c3aed" {} "Phone" }
                    span class="leg-item" { span class="legend-dot" style="background:#d97706" {} "Doomscroll/Media" }
                }
            }

            div class="swimlane-scroll" {
                div id="swim-tooltip" class="swim-tip" {}
                svg class="swim-svg" viewBox=(format!("0 0 {total_w:.0} {svg_h:.0}")) role="img" aria-label="24-hour cross-device timeline" {
                    // Hour gridlines (every 4 hours)
                    @for hr in [0_i64, 4, 8, 12, 16, 20, 24] {
                        @let gx = label_w + ((hr as f64 / 24.0) * plot_w);
                        line x1=(format!("{gx:.1}")) y1="12" x2=(format!("{gx:.1}")) y2=(format!("{grid_bottom:.0}"))
                             stroke="#e4e4e7" stroke-width="1" stroke-dasharray="2 3" {}
                        text x=(format!("{gx:.1}")) y=(format!("{hour_y:.0}")) text-anchor="middle" fill="#71717a" font-size="9.5" {
                            (format!("{hr:02}:00"))
                        }
                    }

                    // Lane tracks
                    @for (name, y) in [("Rest", 18.0), ("Laptop", 50.0), ("Phone", 82.0)] {
                        text x="6" y=(format!("{:.1}", y + 14.0)) fill="#52525b" font-size="10.5" font-weight="600" { (name) }
                        rect x=(format!("{label_w:.1}")) y=(format!("{y:.1}"))
                             width=(format!("{plot_w:.1}")) height="20" rx="5" fill="#f4f4f5" stroke="#e4e4e7" stroke-width="1" {}
                    }
                    @if has_calendar {
                        text x="6" y="128.0" fill="#52525b" font-size="10.5" font-weight="600" { "Calendar" }
                        rect x=(format!("{label_w:.1}")) y="114.0"
                             width=(format!("{plot_w:.1}")) height="20" rx="5" fill="#f4f4f5" stroke="#e4e4e7" stroke-width="1" {}
                    }

                    // Swimlane activity blocks
                    @for blk in &insights.swimlane {
                        @let x1 = pct_x(blk.start_utc_ms);
                        @let x2 = pct_x(blk.end_utc_ms);
                        @let bw = (x2 - x1).max(2.2);
                        @let y = lane_y(blk.lane) + 2.0;
                        @let is_doom = blk.lane == SwimLane::Phone
                            && doom_packages.iter().any(|p| blk.label.to_ascii_lowercase().contains(p));
                        @let fill = match blk.lane {
                            SwimLane::Rest => if blk.category == "Sleep" { "#4f46e5" } else { "#71717a" },
                            SwimLane::Laptop => color_for_category(&blk.category, "#2563eb"),
                            SwimLane::Phone => if is_doom { "#d97706" } else { "#7c3aed" },
                            SwimLane::Calendar => "#10b981",
                        };
                        @let opacity = if blk.lane == SwimLane::Rest && blk.category != "Sleep" { "0.35" } else { "0.92" };
                        @let t1 = format_local_time(blk.start_utc_ms, insights.tz_offset_secs);
                        @let t2 = format_local_time(blk.end_utc_ms, insights.tz_offset_secs);
                        @let dur = format_duration(blk.end_utc_ms - blk.start_utc_ms);
                        @let tip_text = format!("{} ({}) · {} · {} → {}", blk.label, blk.category, dur, t1, t2);
                        rect x=(format!("{x1:.1}")) y=(format!("{y:.1}"))
                             width=(format!("{bw:.1}")) height="16" rx="3.5"
                             fill=(fill) fill-opacity=(opacity)
                             data-tip=(tip_text) {
                            title { (tip_text) }
                        }
                    }

                    // ListenBrainz dots along the bottom of Laptop/Phone gap
                    @for (ts, track_label) in &insights.listen_marks {
                        @let mx = pct_x(*ts);
                        @let mtip = format!("♫ {} · {}", track_label, format_local_time(*ts, insights.tz_offset_secs));
                        circle cx=(format!("{mx:.1}")) cy="109" r="3" fill="#10b981" data-tip=(mtip) {
                            title { (mtip) }
                        }
                    }

                    // Current time indicator line when viewing today
                    @if let Some(nx) = now_line_x {
                        line x1=(format!("{nx:.1}")) y1="10" x2=(format!("{nx:.1}")) y2=(format!("{grid_bottom:.0}"))
                             stroke="#111111" stroke-width="1.5" stroke-opacity="0.75" {}
                        circle cx=(format!("{nx:.1}")) cy="10" r="2.8" fill="#2563eb" {}
                    }
                }
            }
        }
    }
}

fn color_for_category<'a>(cat: &str, fallback: &'a str) -> &'a str {
    match cat {
        "Dev" => "#5eead4",
        "Browser" => "#7dd3fc",
        "Comms" => "#f6ad55",
        "Media" => "#b794f4",
        "Private" => "#64748b",
        "Other" => "#94a3b8",
        _ => fallback,
    }
}
