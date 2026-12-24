//! Apps that moved the most network traffic, from per-service counters.
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::overview::telemetry::*;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;

const COLLAPSED_APPS: usize = 5;

#[derive(Clone, Debug, PartialEq)]
struct AppUsage {
    name: String,
    downloaded: f64,
    uploaded: f64,
}

impl AppUsage {
    fn total(&self) -> f64 {
        self.downloaded + self.uploaded
    }
}

/// Apps with measured traffic, busiest first.
fn decode_app_usage(payload: &Value) -> Vec<AppUsage> {
    let mut apps: Vec<AppUsage> = list(payload, &["/apps"])
        .iter()
        .filter_map(|app| {
            let count = |pointer| number(app, &[pointer]).filter(|v| v.is_finite() && *v >= 0.0);
            Some(AppUsage {
                name: raw_text(app, &["/name", "/id"])?,
                downloaded: count("/rx_bytes")?,
                uploaded: count("/tx_bytes")?,
            })
        })
        .filter(|app| app.total() > 0.0)
        .collect();
    apps.sort_by(|a, b| b.total().total_cmp(&a.total()));
    apps
}

/// Explains an empty list.
fn empty_reason(status: &str) -> &'static str {
    match status {
        "unsupported" => "This host does not support per-app traffic measurement.",
        "disabled" => "Per-app traffic measurement is turned off on this server.",
        "unavailable" => "Per-app traffic is unavailable right now.",
        _ => "No app traffic measured yet. The first results appear within a few minutes.",
    }
}

/// Explains why listed totals no longer grow.
fn stopped_reason(status: &str) -> Option<&'static str> {
    (status == "disabled").then(|| empty_reason(status))
}

/// Width of a bar segment in percent of the busiest app.
fn share(bytes: f64, busiest: f64) -> f64 {
    if busiest > 0.0 {
        (bytes / busiest * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    }
}

#[component]
pub(super) fn AppNetworkUsage(days: RwSignal<u32>) -> impl IntoView {
    let context = app();
    let can_read = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let usage = use_api_when(
        can_read,
        Signal::derive(move || {
            context.history_revision.track();
            format!("/api/v1/auth/system/network/apps?days={}", days.get())
        }),
    );
    let apps = Memo::new(move |_| usage.data.with(decode_app_usage));
    let status = Memo::new(move |_| {
        usage
            .data
            .with(|v| raw_text(v, &["/status"]).unwrap_or_default())
    });
    let expanded = RwSignal::new(false);
    let busiest = move || apps.with(|apps| apps.first().map_or(0.0, AppUsage::total));
    let visible = move || {
        let limit = if expanded.get() {
            usize::MAX
        } else {
            COLLAPSED_APPS
        };
        apps.with(|apps| apps.iter().take(limit).cloned().collect::<Vec<_>>())
    };
    let measured_since = move || {
        if usage.error.get().is_some() {
            return None;
        }
        let raw = usage.data.with(|v| raw_text(v, &["/measured_since"]))?;
        let at = af_web_core::charts::parse_utc_timestamp_str_ms(&raw)?;
        let date = af_web_core::format::format_date_ms(at, &crate::tabs::l10n::locale(context));
        Some(tt_with(
            context,
            "Measured since {date}",
            &[("date", &date)],
        ))
    };

    view! {
        <Show when=move || can_read.get()>
            <div class="af-ov-apps" data-testid="app-network-usage">
                <div class="af-ov-apps-head">
                    <h4>{move || tt(context, "Top apps by traffic")}</h4>
                    <p class="af-ov-chart-cov">{measured_since}</p>
                </div>
                <Show
                    when=move || usage.error.get().is_none() && apps.with(|apps| !apps.is_empty())
                    fallback=move || view! {
                        <p role="note" class="af-ov-empty-note">
                            {move || {
                                if usage.error.get().is_some() {
                                    tt(context, empty_reason("unavailable"))
                                } else if usage.loading.get() {
                                    tt(context, "Loading selected history window…")
                                } else {
                                    tt(context, status.with(|status| empty_reason(status)))
                                }
                            }}
                        </p>
                    }
                >
                    <ol id="af-ov-apps-list" class="af-ov-apps-list">
                        {move || {
                            let busiest = busiest();
                            let locale = crate::tabs::l10n::locale(context);
                            visible()
                                .into_iter()
                                .map(|app| {
                                    let down = share(app.downloaded, busiest);
                                    let up = share(app.uploaded, busiest);
                                    view! {
                                        <li class="af-ov-app">
                                            <span class="af-ov-app-name">{app.name}</span>
                                            <span class="af-ov-app-value">
                                                <Icon name=IconName::Download />
                                                <span class="sr-only">{tt(context, "Downloaded")}</span>
                                                {bytes(&locale, Some(app.downloaded))}
                                            </span>
                                            <span class="af-ov-app-value">
                                                <Icon name=IconName::Upload />
                                                <span class="sr-only">{tt(context, "Uploaded")}</span>
                                                {bytes(&locale, Some(app.uploaded))}
                                            </span>
                                            <span class="af-v2-meter" aria-hidden="true">
                                                <span
                                                    class="af-v2-meter-fill"
                                                    style:width=format!("{down:.2}%")
                                                ></span>
                                                <span
                                                    class="af-v2-meter-fill"
                                                    data-tone="series-2"
                                                    style:left=format!("{down:.2}%")
                                                    style:width=format!("{up:.2}%")
                                                ></span>
                                            </span>
                                        </li>
                                    }
                                })
                                .collect_view()
                        }}
                    </ol>
                    <Show when=move || apps.with(|apps| apps.len() > COLLAPSED_APPS)>
                        <button
                            type="button"
                            class="af-ov-mini-disc"
                            aria-expanded=move || expanded.get().to_string()
                            aria-controls="af-ov-apps-list"
                            on:click=move |_| expanded.update(|open| *open = !*open)
                        >
                            {move || {
                                if expanded.get() {
                                    tt(context, "Show fewer apps")
                                } else {
                                    let count = apps.with(Vec::len).to_string();
                                    tt_with(context, "Show all {count} apps", &[("count", &count)])
                                }
                            }}
                            <Icon name=IconName::ChevronDown class="af-ov-mini-disc-chev" />
                        </button>
                    </Show>
                    <p role="note" class="af-ov-apps-note">
                        {move || {
                            let note = tt(
                                context,
                                "Includes traffic between apps on this server, so the sum can exceed the totals above. VPN tunnels and network file sharing are not listed.",
                            );
                            match status.with(|status| stopped_reason(status)) {
                                Some(reason) => format!("{} {note}", tt(context, reason)),
                                None => note,
                            }
                        }}
                    </p>
                </Show>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn apps_are_ranked_by_total_and_incomplete_or_idle_rows_are_dropped() {
        let apps = decode_app_usage(&json!({"apps": [
            {"id": "jellyfin", "name": "Jellyfin", "rx_bytes": 10, "tx_bytes": 500},
            {"id": "qbittorrent", "name": "qBittorrent", "rx_bytes": 900, "tx_bytes": 100},
            {"id": "sonarr", "name": "Sonarr", "rx_bytes": 0, "tx_bytes": 0},
            {"id": "radarr", "name": "Radarr", "rx_bytes": 5},
            {"id": "plex", "rx_bytes": 1, "tx_bytes": 1}
        ]}));
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["qBittorrent", "Jellyfin", "plex"]);
        assert!(decode_app_usage(&Value::Null).is_empty());
    }

    #[test]
    fn stored_totals_say_when_measurement_is_turned_off() {
        assert_eq!(stopped_reason("disabled"), Some(empty_reason("disabled")));
        assert_eq!(stopped_reason("active"), None);
        assert_eq!(stopped_reason("starting"), None);
    }

    #[test]
    fn bar_segments_of_the_busiest_app_fill_the_track() {
        assert_eq!(share(900.0, 1000.0) + share(100.0, 1000.0), 100.0);
        assert_eq!(share(1.0, 0.0), 0.0);
    }
}
