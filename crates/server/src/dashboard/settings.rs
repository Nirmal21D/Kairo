use maud::{Markup, html};

use super::format_duration;
use crate::{
    doomscroll::{self, DoomscrollConfig, DoomscrollSession},
    queries::DeviceView,
};
pub(super) fn render_settings_tab(
    cfg: &DoomscrollConfig,
    sessions: &[DoomscrollSession],
    devices: &[DeviceView],
) -> Markup {
    let pkg_csv = cfg.packages.join(", ");
    html! {
        div class="two-col" {
            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Doomscroll Detection Rules" }
                    span class="pill pill-amber" { (cfg.threshold_mins) "m threshold" }
                }
                p class="muted-note" {
                    "Continuous phone feed stretches (>= threshold, <= 60s app bounce gaps) highlight in Overview and 24h Rhythm."
                }
                @if !sessions.is_empty() {
                    @for s in sessions.iter().take(4) {
                        @let top_pkg = s.packages.first().map(|p| p.package.as_str()).unwrap_or("feed apps");
                        div class="doom-session" {
                            strong { (s.device_name) } " · " (format_duration(s.active_duration_secs * 1000))
                            span style="color:var(--text-muted);" { " (" (top_pkg) ")" }
                        }
                    }
                }
                form class="doom-form" method="post" action="/settings/doomscroll" {
                    label style="flex:1 1 100%;min-width:260px;" {
                        "Feed packages (comma-separated) · optional: " (doomscroll::OPTIONAL_FEED_PACKAGES.join(", "))
                        input type="text" name="packages" value=(pkg_csv) style="width:100%;";
                    }
                    label style="width:120px;" {
                        "Threshold (m)"
                        input type="number" name="threshold_mins" min="1" max="720" value=(cfg.threshold_mins);
                    }
                    button type="submit" { "Save Rules" }
                }
            }

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Privacy & Security Posture" }
                    span class="pill pill-accent" { "Tailscale-only" }
                }
                div class="app-bars" {
                    div class="cov-meta" { "• Allow-listed metadata schemas only — zero window titles, URLs, paths, or keystrokes." }
                    div class="cov-meta" { "• Android notifications use UsageEvents package interruption counts only (no NotificationListenerService)." }
                    div class="cov-meta" { "• Same-origin CSRF validation active on POST /settings/doomscroll." }
                    div class="cov-meta" { "• Active devices: " (devices.len()) " registered with SHA-256 hashed bearer tokens." }
                }
            }
        }

        section class="card" {
            div class="section-head" {
                span class="section-title" { "API & JSON Endpoints" }
                span class="pill" { "Read-only" }
            }
            div style="display:flex;flex-wrap:wrap;gap:0.45rem;" {
                @for ep in ["/v1/events", "/v1/devices", "/v1/coverage", "/v1/doomscroll", "/v1/sleep", "/v1/analytics", "/v1/connectors"] {
                    a class="pill" href=(ep) { (ep) }
                }
            }
        }
    }
}
