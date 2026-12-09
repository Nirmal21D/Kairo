use maud::{Markup, html};
use telemetry_core::PROJECT_NAME;

use super::format_relative_age;
use crate::{
    devices,
    queries::{DayInsights, DeviceView},
};
pub(super) fn render_sidebar_devices(devices: &[DeviceView], oob: bool) -> Markup {
    let now_ms = devices::now_utc_ms();
    html! {
        div id="sidebar-devices" class="side-devices" hx-swap-oob=[if oob { Some("true") } else { None }] {
            @for d in devices {
                @let fresh = d.last_seen_utc_ms.is_some_and(|t| now_ms - t < 30 * 60_000);
                div class="side-dev" {
                    span {
                        span class=(if !d.revoked && fresh { "dot" } else { "dot dot-warn" }) {}
                        strong style="color:var(--text);font-weight:600;" { (d.name) }
                    }
                    span style="color:var(--text-muted);" {
                        @if let Some(seen) = d.last_seen_utc_ms {
                            (format_relative_age(now_ms, seen))
                        } @else {
                            "waiting"
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn render_sidebar(
    active_tab: &str,
    insights: &DayInsights,
    devices: &[DeviceView],
    events_count: usize,
) -> Markup {
    let tab_href = |t: &str| format!("/?tab={t}&day={}", insights.day);
    let tab_partial = |t: &str| format!("/?tab={t}&day={}&partial=1", insights.day);
    let nav_items = [
        ("overview", "Overview", String::new()),
        ("timeline", "Timeline", format!("{events_count}")),
        ("health", "Health & Sync", format!("{} dev", devices.len())),
        ("settings", "Settings", String::new()),
    ];

    html! {
        aside class="sidebar" {
            div {
                div class="brand" {
                    span class="brand-ring" aria-hidden="true" {}
                    div {
                        h1 { (PROJECT_NAME) }
                        div class="brand-sub" { "Tailscale Personal Hub" }
                    }
                }
                button id="live-toggle" type="button" class="live-pill-btn"
                    onclick="window.toggleTelemetryLive()" {
                    span style="display:flex;align-items:center;" {
                        span class="dot" {}
                        span class="live-label" { "Live · Auto-refresh" }
                    }
                }
                nav class="nav-group" aria-label="Primary navigation" {
                    @for (key, label, badge) in &nav_items {
                        a class=(if active_tab == *key { "nav-link active" } else { "nav-link" })
                          data-tab=(*key)
                          href=(tab_href(key))
                          hx-get=(tab_partial(key))
                          hx-target="#main-content"
                          hx-swap="innerHTML"
                          hx-push-url=(tab_href(key)) {
                            span style="display:flex;align-items:center;gap:0.55rem;" {
                                (crate::icons::icon(key, "nav-ico"))
                                (label)
                            }
                            @if !badge.is_empty() {
                                span class="nav-badge" { (badge) }
                            }
                        }
                    }
                }
                div style="margin-top:0.95rem;" {
                    div style="font-size:0.68rem;text-transform:uppercase;letter-spacing:0.08em;color:var(--sidebar-dim);margin-bottom:0.35rem;font-weight:700;" { "Device Filter" }
                    div class="device-filter-bar" {
                        a class="df-btn active" href=(format!("/?tab=overview&day={}", insights.day))
                          hx-get=(format!("/?tab=overview&day={}&partial=1", insights.day))
                          hx-target="#main-content" hx-swap="innerHTML" { "All" }
                        a class="df-btn" href=(format!("/?tab=timeline&source=laptop&day={}", insights.day))
                          hx-get=(format!("/?tab=timeline&source=laptop&day={}&partial=1", insights.day))
                          hx-target="#main-content" hx-swap="innerHTML" { "Laptop" }
                        a class="df-btn" href=(format!("/?tab=timeline&source=phone&day={}", insights.day))
                          hx-get=(format!("/?tab=timeline&source=phone&day={}&partial=1", insights.day))
                          hx-target="#main-content" hx-swap="innerHTML" { "Mobile" }
                    }
                }
            }

            div class="sidebar-foot" {
                (render_sidebar_devices(devices, false))
            }
        }
    }
}

pub(super) fn render_mobile_nav(active_tab: &str, day: &str) -> Markup {
    let items = [
        ("overview", "Overview"),
        ("timeline", "Timeline"),
        ("health", "Health"),
        ("settings", "Settings"),
    ];
    html! {
        nav class="mobile-nav" aria-label="Mobile navigation" {
            @for (key, label) in items {
                a class=(if active_tab == key { "mob-item active" } else { "mob-item" })
                  data-tab=(key)
                  href=(format!("/?tab={key}&day={day}"))
                  hx-get=(format!("/?tab={key}&day={day}&partial=1"))
                  hx-target="#main-content"
                  hx-swap="innerHTML"
                  hx-push-url=(format!("/?tab={key}&day={day}")) {
                    span { (label) }
                }
            }
        }
    }
}

pub(super) fn render_topbar(title: &str, active_tab: &str, insights: &DayInsights) -> Markup {
    let prev_url = format!("/?tab={active_tab}&day={}", insights.prev_day);
    let prev_partial = format!("/?tab={active_tab}&day={}&partial=1", insights.prev_day);
    let next_url = format!("/?tab={active_tab}&day={}", insights.next_day);
    let next_partial = format!("/?tab={active_tab}&day={}&partial=1", insights.next_day);
    let today_url = format!("/?tab={active_tab}");
    let today_partial = format!("/?tab={active_tab}&partial=1");
    html! {
        header class="topbar" {
            h2 class="page-title" { (title) }
            div class="day-switcher" {
                a class="day-btn" href=(prev_url) hx-get=(prev_partial) hx-target="#main-content" hx-swap="innerHTML" hx-push-url=(prev_url) aria-label="Previous day" { "‹" }
                form class="day-date-form" method="get" action="/" {
                    input type="hidden" name="tab" value=(active_tab);
                    input type="date" name="day" value=(insights.day) onchange="this.form.submit()";
                }
                @if !insights.is_today {
                    a class="day-btn" href=(next_url) hx-get=(next_partial) hx-target="#main-content" hx-swap="innerHTML" hx-push-url=(next_url) aria-label="Next day" { "›" }
                    a class="day-btn" href=(today_url) hx-get=(today_partial) hx-target="#main-content" hx-swap="innerHTML" hx-push-url=(today_url) { "Today" }
                } @else {
                    span class="day-btn" style="opacity:0.35;pointer-events:none;" { "›" }
                }
            }
        }
    }
}
