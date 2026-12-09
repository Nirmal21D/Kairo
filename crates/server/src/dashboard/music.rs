use maud::{Markup, html};

use crate::queries::{ConnectorView, DayInsights, MusicSummary};

fn music_has_asleep_filter_ui(insights: &DayInsights, summary: &MusicSummary) -> bool {
    summary.include_sleep_listens
        || summary.likely_asleep_excluded > 0
        || insights.music_likely_asleep_day > 0
}

pub(super) fn render_music_summary(
    insights: &DayInsights,
    summary: &MusicSummary,
    connectors: &[ConnectorView],
) -> Markup {
    let lb = connectors.iter().find(|c| c.connector == "listenbrainz");
    if summary.total_listens == 0 && lb.is_none() && !music_has_asleep_filter_ui(insights, summary)
    {
        return html! {
            article class="card col-4 kpi-card" {
                div class="kpi-top" {
                    span { "Music (ListenBrainz)" }
                    span class="pill" { "Off" }
                }
                div class="kpi-mid" {
                    div class="kpi-value" { "0" }
                }
                div class="kpi-sub" { "No ListenBrainz listens imported yet" }
            }
        };
    }

    html! {
        article class="card col-4 kpi-card" {
            div class="kpi-top" {
                span { "Music (ListenBrainz)" }
                @if let Some(c) = lb {
                    @if c.last_error.is_some() {
                        span class="pill pill-amber" { "Error" }
                    } @else if c.backfill_done {
                        span class="pill pill-slate" { "Synced" }
                    } @else {
                        span class="pill pill-sky" { "Backfilling" }
                    }
                }
            }
            div class="kpi-mid" {
                div class="kpi-value" {
                    @if insights.music_listens_day > 0 { (insights.music_listens_day) } @else { (summary.total_listens) }
                }
                @if insights.music_listens_day > 0 && insights.is_today {
                    span style="font-size:0.78rem;color:var(--text-muted);" { "total " (summary.total_listens) }
                }
            }
            div class="kpi-sub" {
                (summary.listens_last_24h) " last 24h · "
                a href="/?tab=timeline&source=listenbrainz" { "Show music timeline" }
                @if music_has_asleep_filter_ui(insights, summary) {
                    " · "
                    @if summary.include_sleep_listens {
                        a href=(format!("/?tab=overview&day={}&include_sleep_listens=false", insights.day)) {
                            "Exclude asleep tracks"
                        }
                    } @else {
                        (insights.music_likely_asleep_day) " asleep excluded · "
                        a href=(format!("/?tab=overview&day={}&include_sleep_listens=true", insights.day)) {
                            "Include asleep"
                        }
                    }
                }
                @if let Some((track, artist)) = insights.music_recent_tracks.first() {
                    div style="margin-top:0.2rem;color:var(--text-dim);" {
                        "Latest: " (track) " — " (artist)
                    }
                }
                @if !summary.top_artists.is_empty() {
                    div style="margin-top:0.2rem;color:var(--text-muted);" {
                        "Top: "
                        @for (idx, a) in summary.top_artists.iter().take(3).enumerate() {
                            @if idx > 0 { ", " }
                            (a.artist_name) " (" (a.listen_count) ")"
                        }
                    }
                }
            }
        }
    }
}
