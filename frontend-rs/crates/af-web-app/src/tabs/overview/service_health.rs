//! Service health summary: status counts, map/list switcher and the topology map.
use super::telemetry::*;
use crate::state::{app, ApiResource, TabId};
use crate::tabs::l10n::tt;
use af_web_core::topology::{is_core_service, is_service_exception};
use af_web_ui::{AppTopologyMap, Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;

const PHONE_TOPOLOGY_BREAKPOINT_PX: f64 = 640.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ServiceHealthCounts {
    pub(super) core: usize,
    pub(super) running: usize,
    pub(super) stopped: usize,
    pub(super) exceptions: usize,
}

pub(super) fn summarize_service_counts(rows: &[(String, Value)]) -> ServiceHealthCounts {
    let mut counts = ServiceHealthCounts::default();
    for (id, value) in rows {
        if is_core_service(id) || id.trim_end_matches(".service") == "aetherflow-runner" {
            counts.core += 1;
        }
        if is_service_exception(value) {
            counts.exceptions += 1;
        }
        match value["status"].as_str() {
            Some("running" | "active") => counts.running += 1,
            Some("stopped" | "inactive" | "disabled") => counts.stopped += 1,
            _ => {}
        }
    }
    counts
}

pub(super) fn default_topology_mode_for_width(width: Option<f64>) -> &'static str {
    match width {
        Some(width)
            if width.is_finite() && width > 0.0 && width <= PHONE_TOPOLOGY_BREAKPOINT_PX =>
        {
            "list"
        }
        _ => "graph",
    }
}

/// Default Service health view once the map's data is known: List on phones, and List
/// whenever the canvas is narrower than the map needs at its legibility floor
/// (`af_web_ui::topology_fit_min_canvas_width`), so the default view never ends mid-card.
/// Map otherwise. Unknown or invalid measurements fall back to the width-only rule.
// Called from the wasm32-only panel measure Effect (and unit tests).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn default_topology_mode(
    canvas_width: Option<f64>,
    min_canvas_width: Option<f64>,
) -> &'static str {
    if default_topology_mode_for_width(canvas_width) == "list" {
        return "list";
    }
    match (canvas_width, min_canvas_width) {
        (Some(canvas), Some(needed))
            if canvas.is_finite() && canvas > 0.0 && needed.is_finite() && canvas < needed =>
        {
            "list"
        }
        _ => "graph",
    }
}

/// A click, or a key the tablist acts on, that lands on a Map/List tab is the user's pick,
/// even when it re-selects the current tab (the mode signal then does not change).
pub(super) fn is_mode_pick_event(event_type: &str, key: &str, on_tab: bool) -> bool {
    on_tab
        && match event_type {
            "click" => true,
            "keydown" => matches!(
                key,
                "Enter" | " " | "Spacebar" | "ArrowLeft" | "ArrowRight" | "Home" | "End"
            ),
            _ => false,
        }
}

/// Whether an event's target is (inside) a `role="tab"` element.
fn event_targets_tab(event: &web_sys::Event) -> bool {
    event
        .target()
        .and_then(|target| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(target).ok())
        .and_then(|element| element.closest("[role=\"tab\"]").ok().flatten())
        .is_some()
}

fn initial_topology_mode() -> String {
    #[cfg(target_arch = "wasm32")]
    let width = web_sys::window()
        .and_then(|window| window.inner_width().ok())
        .and_then(|value| value.as_f64());
    #[cfg(not(target_arch = "wasm32"))]
    let width = None;
    default_topology_mode_for_width(width).to_string()
}

#[component]
pub(super) fn ServiceHealth(
    services: Memo<Vec<(String, Value)>>,
    topology: ApiResource,
) -> impl IntoView {
    let context = app();
    let topology_mode = RwSignal::new(initial_topology_mode());
    let panel_ref = NodeRef::<leptos::html::Section>::new();
    // Set by any click or tablist key on a Map/List tab (B3-7), and by any mode change that is
    // not the automatic default. A user pick is never overridden by the default-mode rule.
    let user_picked = StoredValue::new(false);
    let record_pick = move |event: &web_sys::Event, key: &str| {
        if is_mode_pick_event(&event.type_(), key, event_targets_tab(event)) {
            user_picked.set_value(true);
        }
    };
    let links = Memo::new(move |_| {
        topology.data.with(|v| {
            list(v, &["/edges", "/links"])
                .iter()
                .filter_map(|edge| {
                    Some((
                        raw_text(edge, &["/source", "/from"])?,
                        raw_text(edge, &["/target", "/to"])?,
                    ))
                })
                .collect::<Vec<_>>()
        })
    });
    #[cfg(target_arch = "wasm32")]
    {
        // Read the default view once, after the topology data is available. A mode the user
        // picked before then is never overridden.
        let measured = StoredValue::new(false);
        let auto_mode = StoredValue::new(topology_mode.get_untracked());
        Effect::new(move |_| {
            let mode = topology_mode.get();
            if auto_mode.with_value(|auto| *auto != mode) {
                user_picked.set_value(true);
            }
        });
        Effect::new(move |_| {
            if measured.get_value() {
                return;
            }
            let Some(panel) = panel_ref.get() else {
                return;
            };
            if topology.loading.get() || services.with(Vec::is_empty) {
                return;
            }
            // The map root spans the panel content box in both Map and List mode.
            let width = panel
                .query_selector(".af-topology-root")
                .ok()
                .flatten()
                .map(|root| root.get_bounding_client_rect().width())
                .unwrap_or_else(|| panel.get_bounding_client_rect().width());
            if !(width.is_finite() && width > 0.0) {
                return;
            }
            measured.set_value(true);
            if user_picked.get_value() {
                return;
            }
            let needed = services.with(|rows| {
                links.with(|edges| af_web_ui::topology_fit_min_canvas_width(rows, edges))
            });
            let next = default_topology_mode(Some(width), needed);
            if topology_mode.get_untracked() != next {
                auto_mode.set_value(next.to_string());
                topology_mode.set(next.to_string());
            }
        });
    }
    let counts = Memo::new(move |_| services.with(|rows| summarize_service_counts(rows)));
    view! {
        <section class="af-v2-panel af-v2-panel--pad af-ov-services" node_ref=panel_ref>
            <div class="af-v2-panel-head">
                <div
                    class="af-ov-head-group"
                    on:click=move |event| record_pick(&event, "")
                    on:keydown=move |event| record_pick(&event, &event.key())
                >
                    <h3>{move || tt(context, "Overview.serviceHealth")}</h3>
                    <af_web_ui::TopologyModeSwitcher active=topology_mode />
                </div>
                <div class="af-v2-tools af-ov-services-tools">
                    <div class="af-v2-legend af-ov-service-stats">
                        {[
                            ("Overview.corePlatformCount", Some("accent"), 0u8),
                            ("Overview.runningCount", None, 1u8),
                            ("Overview.stoppedCount", Some("muted"), 2u8),
                            ("Overview.exceptionsCount", Some("bad"), 3u8),
                        ]
                            .into_iter()
                            .map(|(key, dot_tone, slot)| {
                                view! {
                                    <span>
                                        <span
                                            aria-hidden="true"
                                            class="af-v2-dot"
                                            data-tone=dot_tone
                                        ></span>
                                        <span>{move || tt(context, key)}</span>
                                        <strong>
                                            {move || {
                                                let summary = counts.get();
                                                match slot {
                                                    0 => summary.core,
                                                    1 => summary.running,
                                                    2 => summary.stopped,
                                                    _ => summary.exceptions,
                                                }
                                            }}
                                        </strong>
                                    </span>
                                }
                            })
                            .collect_view()}
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        on:click=move |_| context.select_tab(TabId::Services)
                    >
                        <span>{move || tt(context, "Inspect Units")}</span>
                        <Icon name=IconName::ChevronRight class="af-ov-btn-chev" />
                    </button>
                </div>
            </div>
            <AppTopologyMap
                services=Signal::derive(move || services.get())
                links=Signal::derive(move || links.get())
                mode=topology_mode
                fit_content=true
            />
            <Show when=move || topology.error.get().is_some()>
                <p class="af-ov-topo-error" role="status">
                    {move || tt(
                        context,
                        "Topology discovery unavailable; showing live service inventory.",
                    )}
                </p>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_topology_mode_uses_list_on_phones_and_graph_on_larger_screens() {
        assert_eq!(default_topology_mode_for_width(Some(390.0)), "list");
        assert_eq!(default_topology_mode_for_width(Some(639.9)), "list");
        assert_eq!(default_topology_mode_for_width(Some(640.0)), "list");
        assert_eq!(default_topology_mode_for_width(Some(640.1)), "graph");
        assert_eq!(default_topology_mode_for_width(Some(1440.0)), "graph");
        assert_eq!(default_topology_mode_for_width(Some(0.0)), "graph");
        assert_eq!(default_topology_mode_for_width(Some(f64::NAN)), "graph");
        assert_eq!(default_topology_mode_for_width(None), "graph");
    }

    #[test]
    fn mode_tab_clicks_and_keys_record_a_user_pick() {
        // Any click on a tab counts, including the already-selected one.
        assert!(is_mode_pick_event("click", "", true));
        for key in ["Enter", " ", "ArrowLeft", "ArrowRight", "Home", "End"] {
            assert!(is_mode_pick_event("keydown", key, true), "{key}");
        }
        // Tab (focus move), other keys and events off the tabs do not.
        assert!(!is_mode_pick_event("keydown", "Tab", true));
        assert!(!is_mode_pick_event("keydown", "a", true));
        assert!(!is_mode_pick_event("click", "", false));
        assert!(!is_mode_pick_event("keydown", "Enter", false));
        assert!(!is_mode_pick_event("focus", "", true));
    }

    #[test]
    fn default_topology_mode_opens_list_when_the_map_cannot_fit_at_the_floor() {
        // Standard 16-service dashboard map: compact natural width 1010px -> floor 933.3px.
        let standard = Some(933.3);
        assert_eq!(default_topology_mode(Some(709.0), standard), "list"); // 1024 window
        assert_eq!(default_topology_mode(Some(941.9), standard), "graph"); // 1280, classic scrollbar
        assert_eq!(default_topology_mode(Some(952.0), standard), "graph"); // 1280 window
        assert_eq!(default_topology_mode(Some(1104.0), standard), "graph"); // 1440 window
        assert_eq!(default_topology_mode(Some(1580.0), standard), "graph"); // 1920 window
        assert_eq!(default_topology_mode(Some(933.3), standard), "graph");
        assert_eq!(default_topology_mode(Some(933.2), standard), "list");
        // Dense 40-service map needs far more than the 1440 canvas.
        assert_eq!(default_topology_mode(Some(1104.0), Some(1520.0)), "list");
        // Phones stay List whatever the map needs.
        assert_eq!(default_topology_mode(Some(358.0), Some(600.0)), "list");
        assert_eq!(default_topology_mode(Some(640.0), None), "list");
        // Unknown inputs fall back to Map on desktop widths.
        assert_eq!(default_topology_mode(Some(1104.0), None), "graph");
        assert_eq!(default_topology_mode(Some(1104.0), Some(f64::NAN)), "graph");
        assert_eq!(default_topology_mode(None, standard), "graph");
        assert_eq!(default_topology_mode(Some(f64::NAN), standard), "graph");
    }

    #[test]
    fn summarize_service_counts_tallies_core_running_stopped_and_exceptions() {
        let rows = vec![
            ("aetherflow-api".to_string(), json!({ "status": "running" })),
            (
                "aetherflow-runner.service".to_string(),
                json!({ "status": "active" }),
            ),
            ("jellyfin".to_string(), json!({ "status": "running" })),
            ("sonarr".to_string(), json!({ "status": "failed" })),
            ("radarr".to_string(), json!({ "status": "stopped" })),
            ("bazarr".to_string(), json!({ "status": "inactive" })),
        ];
        let summary = summarize_service_counts(&rows);
        assert_eq!(
            summary,
            ServiceHealthCounts {
                core: 2,
                running: 3,
                stopped: 2,
                exceptions: 1,
            }
        );
    }
}
