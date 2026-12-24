//! Apps that moved the most network traffic, from per-service counters.
use crate::state::{app, use_api_typed_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::overview::telemetry::*;
use af_web_core::models::api_network::{AppTraffic, AppTrafficReport, AppTrafficStatus};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;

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
fn rank_apps(report: &AppTrafficReport) -> Vec<AppUsage> {
    let mut apps: Vec<AppUsage> = report
        .apps
        .iter()
        .map(
            |AppTraffic {
                 id,
                 name,
                 rx_bytes,
                 tx_bytes,
                 ..
             }| AppUsage {
                name: if name.is_empty() { id } else { name }.clone(),
                downloaded: *rx_bytes as f64,
                uploaded: *tx_bytes as f64,
            },
        )
        .filter(|app| app.total() > 0.0)
        .collect();
    apps.sort_by(|a, b| b.total().total_cmp(&a.total()));
    apps
}

/// Explains an empty list.
fn empty_reason(status: &AppTrafficStatus) -> &'static str {
    match status {
        AppTrafficStatus::Unsupported => "This host does not support per-app traffic measurement.",
        AppTrafficStatus::Disabled => "Per-app traffic measurement is turned off on this server.",
        AppTrafficStatus::Unavailable | AppTrafficStatus::Other(_) => {
            "Per-app traffic is unavailable right now."
        }
        AppTrafficStatus::Starting | AppTrafficStatus::Active => {
            "No app traffic measured yet. The first results appear within a few minutes."
        }
    }
}

/// Explains why listed totals no longer grow.
fn stopped_reason(status: &AppTrafficStatus) -> Option<&'static str> {
    (*status == AppTrafficStatus::Disabled).then(|| empty_reason(status))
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
    let usage = use_api_typed_when::<AppTrafficReport>(
        can_read,
        Signal::derive(move || {
            context.history_revision.track();
            format!("/api/v1/auth/system/network/apps?days={}", days.get())
        }),
    );
    let apps = Memo::new(move |_| usage.data.with(rank_apps));
    let status = Memo::new(move |_| usage.data.with(|report| report.status.clone()));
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
        let raw = usage.data.with(|report| report.measured_since.clone())?;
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
                                    tt(context, empty_reason(&AppTrafficStatus::Unavailable))
                                } else if usage.loading.get() {
                                    tt(context, "Loading selected history window…")
                                } else {
                                    status.with(|status| tt(context, empty_reason(status)))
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
                            match status.with(stopped_reason) {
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

    #[test]
    fn apps_are_ranked_by_total_and_idle_ones_are_dropped() {
        let app = |id: &str, name: &str, rx_bytes, tx_bytes| AppTraffic {
            id: id.into(),
            name: name.into(),
            rx_bytes,
            tx_bytes,
            ..Default::default()
        };
        let apps = rank_apps(&AppTrafficReport {
            apps: vec![
                app("jellyfin", "Jellyfin", 10, 500),
                app("qbittorrent", "qBittorrent", 900, 100),
                app("sonarr", "Sonarr", 0, 0),
                app("plex", "", 1, 1),
            ],
            ..Default::default()
        });
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["qBittorrent", "Jellyfin", "plex"]);
    }

    #[test]
    fn stored_totals_say_when_measurement_is_turned_off() {
        assert!(stopped_reason(&AppTrafficStatus::Disabled).is_some());
        assert_eq!(stopped_reason(&AppTrafficStatus::Active), None);
        assert_eq!(stopped_reason(&AppTrafficStatus::Starting), None);
    }

    #[test]
    fn bar_segments_of_the_busiest_app_fill_the_track() {
        assert_eq!(share(900.0, 1000.0) + share(100.0, 1000.0), 100.0);
        assert_eq!(share(1.0, 0.0), 0.0);
    }
}
