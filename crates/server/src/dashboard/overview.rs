use maud::{Markup, html};

use super::{format_duration, health, music, timeline};
use crate::{
    analytics::AnalyticsSummaryResponse,
    charts,
    doomscroll::{DoomscrollConfig, DoomscrollSession},
    queries::{AppDuration, ConnectorView, DayInsights, MusicSummary, StepsSummary, TimelineItem},
    sleep::{IdleSuspectedBlock, SleepSummaryResponse},
};
pub(super) fn render_overview_tab(
    insights: &DayInsights,
    cross_analytics: &AnalyticsSummaryResponse,
    steps: &StepsSummary,
    sleep: &SleepSummaryResponse,
    music: &MusicSummary,
    connectors: &[ConnectorView],
    doom_cfg: &DoomscrollConfig,
    doom_sessions: &[DoomscrollSession],
    timeline_items: &[TimelineItem],
) -> Markup {
    let total_doom_secs: i64 = doom_sessions.iter().map(|s| s.active_duration_secs).sum();
    let narrative = charts::build_daily_narrative(insights, doom_sessions.len(), total_doom_secs);

    let trend_labels: Vec<String> = insights
        .trends_7d
        .iter()
        .map(|t| t.short_label.clone())
        .collect();
    let focus_series: Vec<i64> = insights
        .trends_7d
        .iter()
        .map(|t| t.laptop_focus_secs / 60)
        .collect();
    let phone_series: Vec<i64> = insights
        .trends_7d
        .iter()
        .map(|t| t.phone_screen_secs / 60)
        .collect();
    let steps_series: Vec<i64> = insights.trends_7d.iter().map(|t| t.steps).collect();

    let day_sleep = if insights.sleep_secs > 0 {
        insights.sleep_secs
    } else if insights.is_today {
        sleep.nights.first().map(|n| n.duration_secs).unwrap_or(0)
    } else {
        0
    };
    let day_steps = if insights.steps_day > 0 {
        insights.steps_day
    } else if insights.is_today {
        steps.steps_today
    } else {
        0
    };

    let cat_pairs: Vec<(String, i64)> = insights
        .laptop_categories
        .iter()
        .map(|c| (c.category.clone(), c.duration_secs))
        .collect();

    let total_screen_secs = insights.laptop_focus_secs + insights.phone_screen_secs;
    let laptop_share_pct = if total_screen_secs > 0 {
        ((insights.laptop_focus_secs as f64 / total_screen_secs as f64) * 100.0).round() as i64
    } else {
        0
    };
    let phone_share_pct = 100 - laptop_share_pct;
    let focus_score = cross_analytics.focus_input_ratio_pct.unwrap_or(0);

    html! {
        @let pending_idle: Vec<&IdleSuspectedBlock> = sleep
            .idle_suspected
            .iter()
            .filter(|b| b.status == "pending")
            .collect();
        @if !pending_idle.is_empty() {
            (health::render_idle_suspected_card(&pending_idle, &insights.day, "overview", "Idle-Screen Check", true))
        }

        // 1. Top Bento Row: Wide Activity Timeline (8 cols) + Total Screen Time & Focus Score (4 cols)
        div class="bento-grid" {
            div class="col-8" {
                (charts::render_24h_swimlane(insights, &doom_cfg.packages))
            }
            article class="card col-4 kpi-card" style="justify-content:space-between;" {
                div {
                    div class="kpi-top" {
                        span class="bento-eyebrow" { "Total Screen & Focus" }
                        @if focus_score > 0 {
                            span class="pill pill-accent" { "Input " (focus_score) "%" }
                        } @else {
                            span class="pill" { (insights.day) }
                        }
                    }
                    div class="bento-stat-num" style="margin-top:0.45rem;" {
                        (format_duration(total_screen_secs * 1000))
                    }
                    div class="split-bar" title=(format!("Laptop {laptop_share_pct}% · Mobile {phone_share_pct}%")) {
                        div class="split-laptop" style=(format!("width:{laptop_share_pct}%")) {}
                        div class="split-mobile" style=(format!("width:{phone_share_pct}%")) {}
                    }
                    div class="kpi-sub" style="display:flex;justify-content:space-between;" {
                        span { "Laptop " (format_duration(insights.laptop_focus_secs * 1000)) }
                        span { "Mobile " (format_duration(insights.phone_screen_secs * 1000)) }
                    }
                }
                p class="muted-note" style="margin:0.65rem 0 0;font-size:0.8rem;line-height:1.45;color:var(--text-dim);" {
                    (narrative)
                }
            }
        }

        // 2. Daily metrics: laptop, mobile, pickups, and rest/movement
        div class="bento-grid" {
            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Focus & Deep Work" }
                    span class="pill pill-accent" { (cross_analytics.deep_focus_blocks) " deep blocks" }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (format_duration(insights.laptop_focus_secs * 1000)) }
                    (charts::render_7d_bars_svg(&focus_series, &trend_labels, "#2563eb", "#dbeafe"))
                }
                div class="kpi-sub" {
                    "Active input " (format_duration(insights.laptop_input_secs * 1000))
                    " · "
                    @if let Some(app) = &cross_analytics.longest_focus_app {
                        "Longest block: " (app)
                    } @else {
                        "Focus activity for the selected day"
                    }
                }
            }

            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Mobile Screen" }
                    span class="pill" { "7-day trend" }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (format_duration(insights.phone_screen_secs * 1000)) }
                    (charts::render_7d_bars_svg(&phone_series, &trend_labels, "#64748b", "#e4e4e7"))
                }
                div class="kpi-sub" {
                    "Secondary device · 7-day trend"
                }
            }

            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Pickups & Alerts" }
                    @if doom_sessions.is_empty() {
                        span class="pill pill-accent" { "Calm" }
                    } @else {
                        span class="pill pill-amber" { (doom_sessions.len()) " doomscroll" }
                    }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (cross_analytics.phone_unlocks_day) }
                }
                div class="kpi-sub" {
                    (insights.phone_notifications) " alerts"
                    @if let Some((top_n_app, top_n_cnt)) = insights.phone_notif_apps.first() {
                        " · top " (top_n_app) " (" (top_n_cnt) ")"
                    }
                }
                div class="kpi-sub" {
                    "Doomscroll "
                    @if doom_sessions.is_empty() { "0m" } @else { (format_duration(total_doom_secs * 1000)) }
                    " · "
                    a href=(format!("/?tab=settings&day={}", insights.day)) { "Rules" }
                }
            }

            article class="card col-3 kpi-card" {
                div class="kpi-top" {
                    span class="bento-eyebrow" { "Rest & Movement" }
                    @if let Some((_, _, chg, conf)) = &insights.sleep_window {
                        span class="pill" { (conf) (if *chg { " · ⚡" } else { "" }) }
                    } @else {
                        span class="pill" { "Daily" }
                    }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { (day_steps) }
                    (charts::render_7d_bars_svg(&steps_series, &trend_labels, "#2563eb", "#dbeafe"))
                }
                div class="kpi-sub" {
                    "Steps today · 7-day " (steps.steps_last_7d)
                    @if let Some(origin) = &insights.steps_origin {
                        " · " (origin)
                    }
                }
                div class="kpi-sub" {
                    "Sleep "
                    @if day_sleep > 0 { (format_duration(day_sleep * 1000)) } @else { "—" }
                    @if sleep.avg_sleep_secs > 0 {
                        " · 7d avg " (format_duration(sleep.avg_sleep_secs * 1000))
                    } @else {
                        " · no recent baseline"
                    }
                }
            }
        }

        // 3. Top Used Apps & Domains + Laptop Focus Share
        div class="bento-grid" {
            section class="card col-4" {
                div class="section-head" {
                    span class="section-title" { "Laptop Focus Share" }
                    span class="pill" { (insights.laptop_categories.len()) " categories" }
                }
                (charts::render_category_donut(
                    &cat_pairs,
                    &format_duration(insights.laptop_focus_secs * 1000),
                    "laptop"
                ))
            }

            section class="card col-4" {
                div class="section-head" {
                    span class="section-title" { "Top Used Apps" }
                    div class="seg-tabs" {
                        button type="button" class="seg-btn active" onclick="window.switchTopPanel('laptop', this)" { "Laptop" }
                        button type="button" class="seg-btn" onclick="window.switchTopPanel('phone', this)" { "Phone" }
                        @if !insights.browser_domains.is_empty() {
                            button type="button" class="seg-btn" onclick="window.switchTopPanel('domains', this)" { "Domains" }
                        }
                    }
                }
                div id="top-panel-laptop" {
                    (render_app_bars(&insights.laptop_top_apps, "#2563eb"))
                }
                div id="top-panel-phone" style="display:none;" {
                    (render_app_bars(&insights.phone_top_apps, "#93c5fd"))
                }
                @if !insights.browser_domains.is_empty() {
                    div id="top-panel-domains" style="display:none;" {
                        (render_app_bars(&insights.browser_domains, "#2563eb"))
                    }
                }
            }
            (music::render_music_summary(insights, music, connectors))
        }

        // 4. Cross-Signal Analytics & 14-Day Personal Baselines
        (render_analytics_panel(cross_analytics))

        @if insights.code_activity.is_some() || insights.health_summary.is_some() {
            div class="two-col" {
                @if insights.code_activity.is_some() || insights.health_summary.is_some() {
                    section class="card" {
                        div class="section-head" {
                            span class="section-title" { "Code & Health Summary" }
                            span class="pill pill-accent" { "Connectors" }
                        }
                        @if let Some(ca) = &insights.code_activity {
                            div class="doom-session" {
                                strong { "GitHub" }
                                div class="cov-meta" {
                                    (ca.commits) " commits · " (ca.prs_opened) " PRs opened · "
                                    (ca.prs_merged) " merged · " (ca.repos_count) " repos"
                                }
                            }
                        }
                        @if let Some(hs) = &insights.health_summary {
                            div class="doom-session" {
                                strong { "Health Connect" }
                                div class="cov-meta" {
                                    @if let Some(d) = hs.distance_m { (format!("{:.2} km ", d / 1000.0)) }
                                    @if let Some(k) = hs.active_kcal { (format!("· {k:.0} kcal ")) }
                                    @if let Some(m) = hs.exercise_mins {
                                        (format!("· {m}m {}", hs.exercise_type.as_deref().unwrap_or("workout")))
                                    }
                                    @if let Some(sm) = hs.hc_sleep_mins {
                                        (format!("· sleep {}h {}m", sm / 60, sm % 60))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 5. Compact Recent Activity preview (keeps Overview scannable while linking to Timeline tab)
        section class="card" {
            div class="section-head" {
                span class="section-title" { "Recent Activity" }
                a class="pill pill-sky" href=(format!("/?tab=timeline&day={}", insights.day)) { "Open full timeline →" }
            }
            @let preview: Vec<&TimelineItem> = timeline_items.iter().take(5).collect();
            @if preview.is_empty() {
                div class="muted-note" { "No recent timeline events recorded yet." }
            } @else {
                div class="event-list" {
                    @for item in preview {
                        @match item {
                            TimelineItem::Event(merged) => (timeline::render_event_card(merged)),
                            TimelineItem::Gap { kind, device_name, start_utc_ms, end_utc_ms, tz_offset_secs } => {
                                (timeline::render_gap_card(*kind, device_name, *start_utc_ms, *end_utc_ms, *tz_offset_secs))
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_analytics_panel(an: &AnalyticsSummaryResponse) -> Markup {
    html! {
        div class="two-col" {
            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Cross-Signal Patterns" }
                    span class="pill pill-accent" { (an.window_days) "d window" }
                }
                @if an.insights.is_empty() {
                    div class="muted-note" { "Collecting more focus, screen, and sleep signals to unlock cross-signal patterns." }
                } @else {
                    div class="app-bars" {
                        @for item in &an.insights {
                            @let pill_cls = match item.tone.as_str() {
                                "positive" => "pill pill-accent",
                                "warn" => "pill pill-amber",
                                _ => "pill",
                            };
                            div class="doom-session" {
                                div style="display:flex;justify-content:space-between;align-items:center;gap:0.5rem;" {
                                    strong { (item.headline) }
                                    span class=(pill_cls) { (item.tone) }
                                }
                                div class="cov-meta" { (item.detail) }
                            }
                        }
                    }
                }
            }

            section class="card" {
                div class="section-head" {
                    span class="section-title" { "Today vs " (an.window_days) "-Day Baseline" }
                    @if let Some(ratio) = an.focus_input_ratio_pct {
                        span class="pill pill-sky" { (ratio) "% active laptop input" }
                    } @else {
                        span class="pill" { (an.phone_unlocks_day) " pickups" }
                    }
                }
                div class="app-bars" {
                    @for b in &an.baselines {
                        @let today_lbl = if b.unit == "secs" { format_duration(b.today_value * 1000) } else { b.today_value.to_string() };
                        @let base_lbl = if b.baseline_avg <= 0 {
                            "building baseline".to_owned()
                        } else if b.unit == "secs" {
                            format!("avg {}", format_duration(b.baseline_avg * 1000))
                        } else {
                            format!("avg {} ({}d)", b.baseline_avg, b.sample_days)
                        };
                        div class="doom-session" style="display:flex;justify-content:space-between;align-items:center;gap:0.6rem;" {
                            div {
                                strong { (b.label) }
                                div class="cov-meta" { (today_lbl) " · " (base_lbl) }
                            }
                            @if let Some(d) = b.delta_pct {
                                @let cls = if d > 0 { "pill pill-accent" } else if d < 0 { "pill pill-amber" } else { "pill" };
                                span class=(cls) { (if d > 0 { "+" } else { "" }) (d) "%" }
                            } @else {
                                span class="pill" { "—" }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_app_bars(apps: &[AppDuration], accent: &str) -> Markup {
    let max_secs = apps
        .iter()
        .map(|a| a.duration_secs)
        .max()
        .unwrap_or(1)
        .max(1);
    html! {
        @if apps.is_empty() {
            div class="muted-note" { "None recorded yet" }
        } @else {
            div class="app-bars" {
                @for app in apps.iter().take(5) {
                    @let pct = ((app.duration_secs as f64 / max_secs as f64) * 100.0).clamp(4.0, 100.0);
                    div class="app-bar-row" {
                        div class="app-bar-head" {
                            span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;max-width:145px;" { (app.name) }
                            span style="color:var(--text-dim);" { (format_duration(app.duration_secs * 1000)) }
                        }
                        div class="app-bar-track" {
                            div class="app-bar-fill" style=(format!("width:{pct:.1}%;background:{accent};")) {}
                        }
                    }
                }
            }
        }
    }
}
