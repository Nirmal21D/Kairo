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
                span class="section-title" { "Devices & Pairing" }
                span class="pill pill-accent" { (devices.len()) " registered" }
            }
            p class="muted-note" {
                "Generate a 10-minute single-use QR / pairing code to enroll a phone or laptop without copying bearer tokens."
            }
            form class="doom-form" method="post" action="/devices/pair/start" style="margin-bottom:0.9rem;" {
                label style="flex:1 1 200px;" {
                    "Device name"
                    input type="text" name="device_name" placeholder="e.g. Pixel 9 or ThinkPad" required;
                }
                label style="width:140px;" {
                    "Kind"
                    select name="device_kind" {
                        option value="phone" { "Phone" }
                        option value="laptop" { "Laptop" }
                    }
                }
                button type="submit" { "Add Device" }
            }
            @if !devices.is_empty() {
                div class="app-bars" {
                    @for d in devices {
                        div class="doom-session" style="display:flex;justify-content:space-between;align-items:center;gap:0.6rem;flex-wrap:wrap;" {
                            div {
                                strong { (d.name) }
                                " · "
                                span class="pill" { (d.kind) }
                                " · "
                                code { (d.token_prefix) "…" }
                                @if d.revoked {
                                    " "
                                    span class="pill pill-coral" { "revoked" }
                                }
                            }
                            @if !d.revoked {
                                form method="post" action="/devices/revoke" style="margin:0;" {
                                    input type="hidden" name="device_id" value=(d.id);
                                    button type="submit" style="background:transparent;border:1px solid #E4E4E7;color:#111111;padding:0.28rem 0.65rem;border-radius:6px;cursor:pointer;" {
                                        "Revoke"
                                    }
                                }
                            }
                        }
                    }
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
