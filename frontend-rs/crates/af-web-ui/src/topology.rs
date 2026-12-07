use crate::{ui_t, ui_t_with};
use af_web_core::{
    markdown::render_qr_svg,
    topology::{
        adjacent_edge_y_at_x, compact_edge_pill_width, compute_tiered_topology_layout,
        compute_tiered_topology_layout_with, matches_topology_query, ServiceGroup,
        TopologyCardNode, TopologyEdgeKind, TopologyEdgeRoute, TopologyIconKind,
        TopologyLayoutOptions, TopologyTier,
    },
};
use gloo_events::{EventListener, EventListenerOptions};
use leptos::prelude::*;
use serde_json::Value;
use std::collections::HashSet;
use wasm_bindgen::JsCast;

#[component]
pub fn QrCodeSvg(
    #[prop(into)] payload: Signal<String>,
    #[prop(optional, into)] label: String,
) -> impl IntoView {
    view! {
        <div
            role="img"
            aria-label=move || ui_t(&label)
            class="af-qr w-48 max-w-full"
            inner_html=move || render_qr_svg(&payload.get())
        ></div>
    }
}

/// Sleek segmented Map | List switcher matching the T3 Environments Map header bar.
/// Uses the `"graph"` / `"list"` tab IDs (`topology-tab-graph` / `topology-tab-list`)
/// so ARIA panel controls and existing selectors stay consistent.
#[component]
pub fn TopologyModeSwitcher(active: RwSignal<String>) -> impl IntoView {
    let tabs: [(&'static str, &'static str); 2] = [("graph", "Map"), ("list", "List")];
    view! {
        <div
            role="tablist"
            aria-label=move || ui_t("Service topology graph")
            class="af-topo-segmented af-v2-seg"
            on:keydown=move |event| {
                let target_id = match event.key().as_str() {
                    "ArrowRight" | "ArrowLeft" => {
                        if active.get_untracked() == "graph" {
                            "list"
                        } else {
                            "graph"
                        }
                    }
                    "Home" => "graph",
                    "End" => "list",
                    _ => return,
                };
                event.prevent_default();
                active.set(target_id.to_string());
                let dom_id = format!("topology-tab-{target_id}");
                if let Some(element) = web_sys::window()
                    .and_then(|window| window.document())
                    .and_then(|document| document.get_element_by_id(&dom_id))
                    .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
                {
                    let _ = element.focus();
                }
            }
        >
            {tabs
                .into_iter()
                .map(|(id, label)| {
                    view! {
                        <button
                            type="button"
                            id=format!("topology-tab-{id}")
                            role="tab"
                            class="af-topo-segmented-tab"
                            class:af-topo-segmented-tab-active=move || active.get() == id
                            aria-selected=move || (active.get() == id).to_string()
                            aria-controls=move || {
                                (active.get() == id).then(|| format!("topology-tabpanel-{id}"))
                            }
                            tabindex=move || if active.get() == id { 0 } else { -1 }
                            on:click=move |_| active.set(id.to_string())
                        >
                            {move || ui_t(label)}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

#[component]
pub fn AppTopologyMap(
    #[prop(into)] services: Signal<Vec<(String, Value)>>,
    #[prop(into)] links: Signal<Vec<(String, String)>>,
    #[prop(optional)] mode: Option<RwSignal<String>>,
    /// Opt-in natural-scale sizing for UI v2: caps default fit at 1:1 (never upscaling),
    /// sizes the SVG canvas to hug the graph height top-aligned under the toolbar, and
    /// places the service/link caption inline in the Map footer legend.
    /// Defaults to `false`, leaving v1 pages byte-for-byte identical.
    #[prop(optional)]
    fit_content: bool,
) -> impl IntoView {
    let external_mode = mode.is_some();
    let mode = mode.unwrap_or_else(|| RwSignal::new("graph".to_string()));
    let zoom = RwSignal::new(1.0f64);
    let pan = RwSignal::new((0.0f64, 0.0f64));
    // Tracks (start_x, start_y, last_x, last_y) during pointer drag.
    let drag = RwSignal::new(None::<(f64, f64, f64, f64)>);
    let did_drag = RwSignal::new(false);
    let search = RwSignal::new(String::new());
    let group_filter = RwSignal::new(None::<ServiceGroup>);
    let hovered_node = RwSignal::new(None::<String>);
    let help_open = RwSignal::new(false);
    let selected_id = RwSignal::new(None::<String>);
    let inspector = RwSignal::new(false);

    // `fit_content` (UI v2) picks the tier spacing from the measured canvas width: the roomy
    // (v1) gutters when the map fits at the legibility floor with them, the compact gutters
    // otherwise. v1 keeps the default geometry.
    let root_ref = NodeRef::<leptos::html::Div>::new();
    let canvas_width = RwSignal::new(None::<f64>);
    let compact_spacing = RwSignal::new(None::<bool>);
    let roomy_floor = Memo::new(move |_| {
        if !fit_content || mode.get() != "graph" {
            return None;
        }
        services
            .with(|rows| {
                links.with(|edges| {
                    (!rows.is_empty()).then(|| {
                        compute_tiered_topology_layout_with(rows, edges, fit_layout_options(false))
                            .width
                    })
                })
            })
            .and_then(topology_fit_floor_width)
    });
    Effect::new(move |_| {
        if !fit_content || mode.get() != "graph" {
            return;
        }
        let next = fit_layout_uses_compact(
            canvas_width.get(),
            roomy_floor.get(),
            compact_spacing.get_untracked(),
        );
        if next.is_some() && compact_spacing.get_untracked() != next {
            compact_spacing.set(next);
        }
    });
    let layout = Memo::new(move |_| {
        if fit_content {
            // Until the canvas is measured, the compact layout (fits more widths) is used.
            let compact = compact_spacing.get().unwrap_or(true);
            compute_tiered_topology_layout_with(
                &services.get(),
                &links.get(),
                fit_layout_options(compact),
            )
        } else {
            compute_tiered_topology_layout(&services.get(), &links.get())
        }
    });
    let layout_is_compact = move || fit_content && compact_spacing.get().unwrap_or(true);
    let matching_ids = Memo::new(move |_| {
        let query = search.get();
        let trimmed = query.trim();
        let active_group = group_filter.get();
        if trimmed.is_empty() && active_group.is_none() {
            None
        } else {
            Some(layout.with(|layout| {
                layout
                    .nodes
                    .iter()
                    .filter(|node| {
                        let group_ok = active_group.is_none_or(|g| node.group == g);
                        let query_ok = trimmed.is_empty() || matches_topology_query(node, trimmed);
                        group_ok && query_ok
                    })
                    .map(|node| node.id.clone())
                    .collect::<HashSet<_>>()
            }))
        }
    });

    let svg_ref = NodeRef::<leptos::svg::Svg>::new();
    let wheel_listener = StoredValue::new_local(None::<EventListener>);
    Effect::new(move |_| {
        // Replace the listener if the graph remounts after switching views.
        wheel_listener.set_value(svg_ref.get().map(|svg| {
            EventListener::new_with_options(
                svg.as_ref(),
                "wheel",
                EventListenerOptions::enable_prevent_default(),
                move |event| {
                    if let Some(event) = event.dyn_ref::<web_sys::WheelEvent>() {
                        if fit_content
                            && wheel_scrolls_fit_canvas(
                                event.delta_x(),
                                event.delta_y(),
                                event.shift_key(),
                            )
                        {
                            // Horizontal swipe or Shift+wheel: let the fit-content canvas wrap
                            // scroll natively instead of zooming below the legibility floor.
                            return;
                        }
                        event.prevent_default();
                        zoom.update(|zoom| {
                            *zoom = (*zoom * if event.delta_y() < 0.0 { 1.1 } else { 0.9 })
                                .clamp(0.4, 4.0);
                        });
                    }
                },
            )
        }));
    });
    on_cleanup(move || wheel_listener.set_value(None));

    // Fit-content maps scroll sideways inside `.af-topology-canvas-wrap` below their legibility
    // floor; track whether content is hidden to the right so the legend can show a text cue.
    let wrap_ref = NodeRef::<leptos::html::Div>::new();
    let hidden_right = RwSignal::new(false);
    let measure_overflow = move || {
        if !fit_content {
            return;
        }
        let next = wrap_ref
            .get_untracked()
            .map(|wrap| {
                canvas_hides_content_right(
                    f64::from(wrap.scroll_left()),
                    f64::from(wrap.client_width()),
                    f64::from(wrap.scroll_width()),
                )
            })
            .unwrap_or(false);
        if hidden_right.get_untracked() != next {
            hidden_right.set(next);
        }
    };
    let wrap_observer = StoredValue::new_local(
        None::<(
            web_sys::ResizeObserver,
            wasm_bindgen::closure::Closure<dyn FnMut(js_sys::Array)>,
        )>,
    );
    Effect::new(move |_| {
        if !fit_content {
            return;
        }
        let wrap = wrap_ref.get();
        layout.track();
        wrap_observer.update_value(|observer| {
            if let Some((observer, _)) = observer.take() {
                observer.disconnect();
            }
        });
        let Some(wrap) = wrap else {
            hidden_right.set(false);
            return;
        };
        let callback = wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(
            move |_entries: js_sys::Array| measure_overflow(),
        );
        if let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            observer.observe(&wrap);
            wrap_observer.set_value(Some((observer, callback)));
        }
        request_animation_frame(measure_overflow);
    });
    on_cleanup(move || {
        wrap_observer.update_value(|observer| {
            if let Some((observer, _)) = observer.take() {
                observer.disconnect();
            }
        });
    });

    // The map root spans the panel content box in Map and List mode, and the SVG's floor
    // `min-width` only widens the scrolling wrap inside it, so the spacing choice never changes
    // the width it is measured from.
    let root_observer = StoredValue::new_local(
        None::<(
            web_sys::ResizeObserver,
            wasm_bindgen::closure::Closure<dyn FnMut(js_sys::Array)>,
        )>,
    );
    Effect::new(move |_| {
        if !fit_content {
            return;
        }
        let Some(root) = root_ref.get() else {
            return;
        };
        root_observer.update_value(|observer| {
            if let Some((observer, _)) = observer.take() {
                observer.disconnect();
            }
        });
        let measure_root = move || {
            if let Some(root) = root_ref.get_untracked() {
                let width = root.get_bounding_client_rect().width();
                if width.is_finite() && width > 0.0 && canvas_width.get_untracked() != Some(width) {
                    canvas_width.set(Some(width));
                }
            }
        };
        let callback = wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(
            move |_entries: js_sys::Array| measure_root(),
        );
        if let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            observer.observe(&root);
            root_observer.set_value(Some((observer, callback)));
        }
        measure_root();
    });
    on_cleanup(move || {
        root_observer.update_value(|observer| {
            if let Some((observer, _)) = observer.take() {
                observer.disconnect();
            }
        });
    });

    let open_inspector = move |id: String| {
        selected_id.set(Some(id));
        inspector.set(true);
    };

    let caption_text = move || {
        let current = layout.get();
        let total = current.nodes.len();
        let edge_count = current.edges.len();
        let total_s = total.to_string();
        let links_s = edge_count.to_string();
        if let Some(matches) = matching_ids.get() {
            let shown_s = matches.len().to_string();
            ui_t_with(
                "{shown} of {total} services · {links} links",
                &[
                    ("shown", shown_s.as_str()),
                    ("total", total_s.as_str()),
                    ("links", links_s.as_str()),
                ],
            )
        } else {
            ui_t_with(
                "{services} services · {links} links",
                &[("services", total_s.as_str()), ("links", links_s.as_str())],
            )
        }
    };

    view! {
        <div class="min-w-0 max-w-full af-topology-root" node_ref=root_ref>
            <Show when=move || !external_mode>
                <div class="flex flex-wrap items-center justify-between gap-3 mb-3">
                    <TopologyModeSwitcher active=mode />
                </div>
            </Show>

            <div class="af-topology-frame" data-mode=move || mode.get()>
                // Top toolbar bar: search filter + quick status filters (dense maps) + help toggle
                <div class="af-topology-toolbar">
                    <div class="flex flex-wrap items-center gap-3 min-w-0 af-topology-toolbar-main">
                        <div class="af-topology-search-wrap">
                            <svg
                                class="pointer-events-none absolute left-2.5 text-[var(--af-topo-subtitle-fg)]"
                                width="15"
                                height="15"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                stroke-width="1.9"
                                stroke-linecap="round"
                                stroke-linejoin="round"
                                aria-hidden="true"
                            >
                                <circle cx="10.5" cy="10.5" r="6.5" />
                                <path d="m16 16 4.5 4.5" />
                            </svg>
                            <input
                                type="search"
                                class="af-topology-search obs-search-input"
                                aria-label=move || ui_t("Find a service")
                                placeholder=move || ui_t("Find a service")
                                prop:value=move || search.get()
                                on:input=move |event| search.set(event_target_value(&event))
                            />
                            <Show when=move || !search.get().is_empty()>
                                <button
                                    type="button"
                                    class="af-topology-search-clear obs-inline-action"
                                    aria-label=move || ui_t("Clear search")
                                    on:click=move |_| search.set(String::new())
                                >
                                    "×"
                                </button>
                            </Show>
                        </div>

                        <Show when=move || layout.with(|l| l.dense)>
                            <div
                                class="af-topo-filter-group af-v2-seg"
                                role="group"
                                aria-label=move || ui_t("Filter services")
                            >
                                {move || {
                                    let (core_n, exc_n, stopped_n) = layout.with(|l| {
                                        let mut c = 0usize;
                                        let mut e = 0usize;
                                        let mut s = 0usize;
                                        for node in &l.nodes {
                                            match node.group {
                                                ServiceGroup::Core => c += 1,
                                                ServiceGroup::Exception => e += 1,
                                                ServiceGroup::Stopped => s += 1,
                                                _ => {}
                                            }
                                        }
                                        (c, e, s)
                                    });
                                    let mut items: Vec<(Option<ServiceGroup>, &'static str, Option<usize>, &'static str)> = vec![
                                        (None, "All", None, ""),
                                    ];
                                    if core_n > 0 {
                                        items.push((Some(ServiceGroup::Core), "Core", Some(core_n), "af-topo-stat-dot af-topo-stat-dot-core"));
                                    }
                                    if exc_n > 0 {
                                        items.push((Some(ServiceGroup::Exception), "Exceptions", Some(exc_n), "af-topo-stat-dot af-topo-stat-dot-exception"));
                                    }
                                    if stopped_n > 0 {
                                        items.push((Some(ServiceGroup::Stopped), "Stopped", Some(stopped_n), "af-topo-stat-dot af-topo-stat-dot-stopped"));
                                    }
                                    items
                                        .into_iter()
                                        .map(|(target, label_key, count, dot_class)| {
                                            let is_active = move || group_filter.get() == target;
                                            view! {
                                                <button
                                                    type="button"
                                                    class="af-topo-filter-btn"
                                                    class:af-topo-filter-btn-active=is_active
                                                    aria-pressed=move || is_active().to_string()
                                                    on:click=move |_| {
                                                        if group_filter.get_untracked() == target {
                                                            group_filter.set(None);
                                                        } else {
                                                            group_filter.set(target);
                                                        }
                                                    }
                                                >
                                                    {(!dot_class.is_empty()).then(|| view! {
                                                        <span aria-hidden="true" class=dot_class></span>
                                                    })}
                                                    <span>{move || ui_t(label_key)}</span>
                                                    {count.map(|n| view! {
                                                        <span class="af-topo-filter-count">{n}</span>
                                                    })}
                                                </button>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </div>
                        </Show>
                    </div>

                    <div class="flex items-center gap-2 af-topology-toolbar-actions">
                        <Show when=move || matching_ids.get().is_some()>
                            <button
                                type="button"
                                class="af-btn"
                                on:click=move |_| {
                                    search.set(String::new());
                                    group_filter.set(None);
                                }
                            >
                                {move || ui_t("Show all")}
                            </button>
                        </Show>
                        <button
                            type="button"
                            class="af-topology-help-btn obs-inline-action"
                            aria-label=move || {
                                if help_open.get() {
                                    ui_t("Hide map help")
                                } else {
                                    ui_t("Show map help")
                                }
                            }
                            aria-expanded=move || help_open.get().to_string()
                            on:click=move |_| help_open.update(|open| *open = !*open)
                        >
                            "?"
                        </button>
                    </div>
                </div>

                <crate::TabPanel id=mode id_prefix="topology">
                    <Show
                        when=move || mode.get() == "graph"
                        fallback=move || {
                            view! {
                                <div class="p-4 space-y-5 min-h-[340px] af-topo-list">
                                    <Show
                                        when=move || {
                                            let matches = matching_ids.get();
                                            layout.with(|layout| {
                                                layout.nodes.iter().any(|node| {
                                                    matches
                                                        .as_ref()
                                                        .is_none_or(|set| set.contains(&node.id))
                                                })
                                            })
                                        }
                                        fallback=move || {
                                            view! {
                                                <div class="py-12 text-center space-y-3">
                                                    <p class="text-sm text-[var(--af-topo-subtitle-fg)]">
                                                        {move || ui_t("No matching services")}
                                                    </p>
                                                    <Show when=move || !search.get().is_empty() || group_filter.get().is_some()>
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            on:click=move |_| {
                                                                search.set(String::new());
                                                                group_filter.set(None);
                                                            }
                                                        >
                                                            {move || ui_t("Show all")}
                                                        </button>
                                                    </Show>
                                                </div>
                                            }
                                        }
                                    >
                                        {[
                                            TopologyTier::Gateway,
                                            TopologyTier::Service,
                                            TopologyTier::Dependency,
                                        ]
                                            .into_iter()
                                            .map(|tier| {
                                                view! {
                                                    <Show when=move || {
                                                        let matches = matching_ids.get();
                                                        layout.with(|layout| {
                                                            layout.nodes.iter().any(|node| {
                                                                node.tier == tier
                                                                    && matches
                                                                        .as_ref()
                                                                        .is_none_or(|set| set.contains(&node.id))
                                                            })
                                                        })
                                                    }>
                                                        <section class="space-y-2">
                                                            <h3 class="af-caps text-[var(--af-topo-subtitle-fg)] af-topo-list-tier-title">
                                                                {move || ui_t(tier.label_key())}
                                                            </h3>
                                                            <div class="grid gap-2 sm:grid-cols-2 lg:grid-cols-3 af-topo-list-grid">
                                                                {move || {
                                                                    let matches = matching_ids.get();
                                                                    layout
                                                                        .get()
                                                                        .nodes
                                                                        .into_iter()
                                                                        .filter(|node| {
                                                                            node.tier == tier
                                                                                && matches
                                                                                    .as_ref()
                                                                                    .is_none_or(|set| {
                                                                                        set.contains(&node.id)
                                                                                    })
                                                                        })
                                                                        .map(|node| {
                                                                            let id = node.id.clone();
                                                                            let label = node.label.clone();
                                                                            let subtitle = localize_card_subtitle(&node);
                                                                            let link_total =
                                                                                node.incoming_count + node.outgoing_count;
                                                                            let row_status = list_row_status(&node);
                                                                            let status_color = node_status_color(&node);
                                                                            let icon = node.icon;
                                                                            let group = node.group;
                                                                            view! {
                                                                                <button
                                                                                    type="button"
                                                                                    class="af-topo-list-row"
                                                                                    class:af-topo-list-row--core=(group == ServiceGroup::Core)
                                                                                    on:click=move |_| open_inspector(id.clone())
                                                                                >
                                                                                    <div class="flex items-center gap-3 min-w-0">
                                                                                        <div class="relative flex items-center justify-center w-9 h-9 shrink-0">
                                                                                            <svg
                                                                                                width="18"
                                                                                                height="18"
                                                                                                viewBox="0 0 18 18"
                                                                                                aria-hidden="true"
                                                                                            >
                                                                                                {render_topology_icon(icon)}
                                                                                            </svg>
                                                                                            <svg
                                                                                                width="10"
                                                                                                height="10"
                                                                                                viewBox="0 0 10 10"
                                                                                                class="absolute -bottom-1 -right-1 af-topo-list-status-dot"
                                                                                                aria-hidden="true"
                                                                                            >
                                                                                                <circle
                                                                                                    cx="5"
                                                                                                    cy="5"
                                                                                                    r="4"
                                                                                                    fill=status_color
                                                                                                    stroke="var(--af-topo-card-bg)"
                                                                                                    stroke-width="1.5"
                                                                                                />
                                                                                            </svg>
                                                                                        </div>
                                                                                        {if fit_content {
                                                                                            view! {
                                                                                                <div class="min-w-0">
                                                                                                    <div class="af-topo-list-title-row">
                                                                                                        <p class="text-sm font-semibold truncate">
                                                                                                            {label}
                                                                                                        </p>
                                                                                                        {(group == ServiceGroup::Core).then(|| view! {
                                                                                                            <crate::Badge
                                                                                                                label=group_key(ServiceGroup::Core)
                                                                                                                tone=group_badge_tone(ServiceGroup::Core)
                                                                                                            />
                                                                                                        })}
                                                                                                    </div>
                                                                                                    <p class="text-xs text-[var(--af-topo-subtitle-fg)] truncate af-topo-list-subtitle">
                                                                                                        {subtitle}
                                                                                                    </p>
                                                                                                </div>
                                                                                            }
                                                                                            .into_any()
                                                                                        } else {
                                                                                            view! {
                                                                                                <div class="min-w-0">
                                                                                                    <p class="text-sm font-semibold truncate">
                                                                                                        {label}
                                                                                                    </p>
                                                                                                    <p class="text-xs text-[var(--af-topo-subtitle-fg)] truncate">
                                                                                                        {subtitle}
                                                                                                    </p>
                                                                                                </div>
                                                                                            }
                                                                                            .into_any()
                                                                                        }}
                                                                                    </div>
                                                                                    {if fit_content {
                                                                                        // One dot + text status treatment in a fixed track;
                                                                                        // Core rows keep their badge beside the title and show
                                                                                        // their health status here too.
                                                                                        let (status_label, tone) = row_status;
                                                                                        view! {
                                                                                            <div class="flex items-center gap-2 shrink-0 af-topo-list-meta">
                                                                                                <span
                                                                                                    class="af-topo-list-status"
                                                                                                    data-tone=tone
                                                                                                >
                                                                                                    <span
                                                                                                        aria-hidden="true"
                                                                                                        class="af-v2-dot"
                                                                                                        data-tone=tone
                                                                                                    ></span>
                                                                                                    <span>
                                                                                                        {move || match &status_label {
                                                                                                            ListStatusLabel::Key(key) => ui_t(key),
                                                                                                            ListStatusLabel::Raw(text) => text.clone(),
                                                                                                        }}
                                                                                                    </span>
                                                                                                </span>
                                                                                            </div>
                                                                                        }
                                                                                            .into_any()
                                                                                    } else {
                                                                                        view! {
                                                                                            <div class="flex items-center gap-2 shrink-0">
                                                                                                <crate::Badge
                                                                                                    label=group_key(group)
                                                                                                    tone=group_badge_tone(group)
                                                                                                />
                                                                                                <span class="text-xs tabular-nums text-[var(--af-topo-subtitle-fg)]">
                                                                                                    {format!("{link_total}")}
                                                                                                </span>
                                                                                            </div>
                                                                                        }
                                                                                            .into_any()
                                                                                    }}
                                                                                </button>
                                                                            }
                                                                        })
                                                                        .collect_view()
                                                                }}
                                                            </div>
                                                        </section>
                                                    </Show>
                                                }
                                            })
                                            .collect_view()}
                                    </Show>
                                </div>
                            }
                        }
                    >
                        <div
                            class="af-topology-canvas-wrap"
                            node_ref=wrap_ref
                            on:scroll=move |_| measure_overflow()
                        >
                            <Show when=move || help_open.get()>
                                <div
                                    role="region"
                                    aria-label=move || ui_t("Service map shortcuts")
                                    class="af-popover af-topo-help-popover"
                                >
                                    <div class="flex items-center justify-between gap-2 mb-1.5">
                                        <p class="font-semibold text-[var(--af-fg-primary)]">
                                            {move || ui_t("Service map shortcuts")}
                                        </p>
                                        <button
                                            type="button"
                                            class="af-topology-search-clear static obs-inline-action"
                                            aria-label=move || ui_t("Hide map help")
                                            on:click=move |_| help_open.set(false)
                                        >
                                            "×"
                                        </button>
                                    </div>
                                    <ul class="space-y-1 text-[var(--af-fg-secondary)] list-disc pl-4">
                                        <li>
                                            {move || {
                                                ui_t(
                                                    "Click a service card to inspect details and connections.",
                                                )
                                            }}
                                        </li>
                                        {if fit_content {
                                            view! {
                                                <li>
                                                    {move || {
                                                        ui_t(
                                                            "Mouse: the wheel zooms; scroll sideways or hold Shift to move along the map; drag to pan.",
                                                        )
                                                    }}
                                                </li>
                                                <li>
                                                    {move || {
                                                        ui_t(
                                                            "Touch: swipe to scroll the map; after zooming in, drag to pan.",
                                                        )
                                                    }}
                                                </li>
                                                <li>
                                                    {move || {
                                                        ui_t(
                                                            "Use the zoom buttons to zoom out or in, and Reset view to fit the map again.",
                                                        )
                                                    }}
                                                </li>
                                            }
                                                .into_any()
                                        } else {
                                            view! {
                                                <li>
                                                    {move || {
                                                        ui_t(
                                                            "Scroll to zoom, drag the canvas to pan, or press Reset view.",
                                                        )
                                                    }}
                                                </li>
                                            }
                                                .into_any()
                                        }}
                                        <li>
                                            {move || {
                                                ui_t(
                                                    "Type in the search box to filter and highlight matching services.",
                                                )
                                            }}
                                        </li>
                                    </ul>
                                </div>
                            </Show>

                            <svg
                                node_ref=svg_ref
                                viewBox=move || {
                                    let current = layout.get();
                                    format!("0 0 {} {}", current.width, current.height)
                                }
                                preserveAspectRatio=if fit_content {
                                    "xMidYMin meet"
                                } else {
                                    "xMidYMid meet"
                                }
                                data-fit-content=fit_content.then_some("true")
                                data-zoomed=move || {
                                    (fit_content
                                        && !fit_view_is_default(zoom.get(), pan.get()))
                                        .then_some("true")
                                }
                                style=("--af-topo-aspect", move || {
                                    fit_content
                                        .then(|| {
                                            layout.with(|l| topology_fit_aspect(l.width, l.height))
                                        })
                                        .flatten()
                                })
                                style=("--af-topo-max-h", move || {
                                    fit_content
                                        .then(|| layout.with(|l| topology_fit_max_height(l.height)))
                                        .flatten()
                                })
                                style=("--af-topo-min-w", move || {
                                    fit_content
                                        .then(|| {
                                            layout.with(|l| {
                                                topology_fit_floor_width(l.width)
                                                    .and_then(format_css_px)
                                            })
                                        })
                                        .flatten()
                                })
                                class=move || {
                                    let dense = layout.with(|l| l.dense);
                                    let dragging = drag.get().is_some();
                                    topology_map_class(dense, dragging, fit_content)
                                }
                                aria-label=move || ui_t("Service topology graph")
                                role="group"
                                on:pointerdown=move |event| {
                                    if fit_content
                                        && event.pointer_type() == "touch"
                                        && fit_view_is_default(
                                            zoom.get_untracked(),
                                            pan.get_untracked(),
                                        )
                                    {
                                        // At the default view, fit-content maps leave touch to the
                                        // native scroller (`touch-action: pan-x pan-y` in v2 CSS).
                                        // Once zoomed or panned, a one-finger drag pans the map
                                        // (`data-zoomed` switches the SVG to `touch-action: none`).
                                        return;
                                    }
                                    let x = event.client_x() as f64;
                                    let y = event.client_y() as f64;
                                    did_drag.set(false);
                                    drag.set(Some((x, y, x, y)));
                                }
                                on:pointerup=move |_| drag.set(None)
                                on:pointerleave=move |_| drag.set(None)
                                on:pointercancel=move |_| {
                                    if fit_content {
                                        drag.set(None);
                                    }
                                }
                                on:pointermove=move |event| {
                                    if let Some((sx, sy, lx, ly)) = drag.get_untracked() {
                                        let nx = event.client_x() as f64;
                                        let ny = event.client_y() as f64;
                                        if did_drag.get_untracked()
                                            || (nx - sx).hypot(ny - sy) > 4.0
                                        {
                                            did_drag.set(true);
                                            let z = zoom.get_untracked().max(0.4);
                                            // Convert CSS pixel drag delta into SVG viewBox units for 1:1 panning.
                                            let units_per_px = svg_ref
                                                .get_untracked()
                                                .map(|svg| {
                                                    let rect = svg.get_bounding_client_rect();
                                                    let rw = rect.width().max(1.0);
                                                    let rh = rect.height().max(1.0);
                                                    layout.with_untracked(|l| {
                                                        (l.width / rw).max(l.height / rh)
                                                    })
                                                })
                                                .unwrap_or(1.0);
                                            let factor = units_per_px / z;
                                            pan.update(|pan| {
                                                pan.0 += (nx - lx) * factor;
                                                pan.1 += (ny - ly) * factor;
                                            });
                                            drag.set(Some((sx, sy, nx, ny)));
                                        }
                                    }
                                }
                            >
                                <defs>
                                    <marker
                                        id="af-topo-arrow-active"
                                        viewBox="0 0 10 10"
                                        refX="8.5"
                                        refY="5"
                                        markerWidth="6.5"
                                        markerHeight="6.5"
                                        orient="auto-start-reverse"
                                    >
                                        <path
                                            d="M 1 1.5 L 9 5 L 1 8.5 Z"
                                            fill="var(--af-topo-active-edge)"
                                        />
                                    </marker>
                                    <marker
                                        id="af-topo-arrow-standby"
                                        viewBox="0 0 10 10"
                                        refX="8.5"
                                        refY="5"
                                        markerWidth="6.5"
                                        markerHeight="6.5"
                                        orient="auto-start-reverse"
                                    >
                                        <path
                                            d="M 1 1.5 L 9 5 L 1 8.5 Z"
                                            fill="var(--af-topo-standby-edge)"
                                        />
                                    </marker>
                                    <marker
                                        id="af-topo-arrow-exception"
                                        viewBox="0 0 10 10"
                                        refX="8.5"
                                        refY="5"
                                        markerWidth="6.5"
                                        markerHeight="6.5"
                                        orient="auto-start-reverse"
                                    >
                                        <path
                                            d="M 1 1.5 L 9 5 L 1 8.5 Z"
                                            fill="var(--af-topo-exception-edge)"
                                        />
                                    </marker>
                                    <marker
                                        id="af-topo-arrow-twoway"
                                        viewBox="0 0 10 10"
                                        refX="8.5"
                                        refY="5"
                                        markerWidth="6"
                                        markerHeight="6"
                                        orient="auto-start-reverse"
                                    >
                                        <path
                                            d="M 1 1.5 L 9 5 L 1 8.5 Z"
                                            fill="var(--af-topo-twoway-edge)"
                                        />
                                    </marker>
                                </defs>

                                <g transform=move || {
                                    let current = layout.get();
                                    let cx = current.width / 2.0;
                                    let cy = current.height / 2.0;
                                    let (x, y) = pan.get();
                                    let z = zoom.get();
                                    format!(
                                        "translate({x},{y}) translate({cx},{cy}) scale({z}) translate(-{cx},-{cy})"
                                    )
                                }>
                                    // Layer 1: Column / tier headers (with subtle tier count & rule in dense multi-column mode)
                                    {move || {
                                        let current = layout.get();
                                        let is_dense = current.dense;
                                        current
                                            .columns
                                            .into_iter()
                                            .map(|col| {
                                                let rule_end = col.x + col.span_width;
                                                let rule_y = col.y + 8.0;
                                                let count = col.count;
                                                view! {
                                                    <g class="af-topo-tier-header">
                                                        <text
                                                            x=col.x
                                                            y=col.y
                                                            text-anchor="start"
                                                            fill="var(--af-topo-subtitle-fg)"
                                                            font-size="12.5"
                                                            font-weight="500"
                                                        >
                                                            {move || {
                                                                let label = ui_t(col.label_key);
                                                                if is_dense {
                                                                    format!("{label} · {count}")
                                                                } else {
                                                                    label
                                                                }
                                                            }}
                                                        </text>
                                                        {is_dense.then(|| {
                                                            view! {
                                                                <line
                                                                    x1=col.x
                                                                    y1=rule_y
                                                                    x2=rule_end
                                                                    y2=rule_y
                                                                    stroke="var(--af-topo-frame-border)"
                                                                    stroke-width="1"
                                                                    opacity="0.7"
                                                                />
                                                            }
                                                        })}
                                                    </g>
                                                }
                                            })
                                            .collect_view()
                                    }}

                                    // Layer 2: Curved cubic Bézier & corridor bus edges
                                    {move || {
                                        let matches = matching_ids.get();
                                        let hovered = hovered_node.get();
                                        let current = layout.get();
                                        let is_dense = current.dense;
                                        let dim_opacity = if is_dense { "0.14" } else { "0.26" };
                                        let mut edges = current.edges;
                                        // Paint hovered incident edges last so their path sits cleanly above shared bus rails.
                                        if let Some(ref hid) = hovered {
                                            edges.sort_by_key(|edge| {
                                                edge.source == *hid || edge.target == *hid
                                            });
                                        }
                                        edges
                                            .into_iter()
                                            .map(|edge| {
                                                let stroke = edge_stroke_color(edge.kind);
                                                let is_incident = hovered.as_deref().is_some_and(
                                                    |hid| hid == edge.source || hid == edge.target,
                                                );
                                                let dimmed_by_hover =
                                                    hovered.is_some() && !is_incident;
                                                let dimmed_by_search =
                                                    matches.as_ref().is_some_and(|set| {
                                                        !set.contains(&edge.source)
                                                            && !set.contains(&edge.target)
                                                    });
                                                let dimmed = dimmed_by_hover || dimmed_by_search;
                                                let base_width = if is_dense && !edge.show_pill {
                                                    edge_stroke_width(edge.kind) * 0.88
                                                } else {
                                                    edge_stroke_width(edge.kind)
                                                };
                                                let stroke_width = if is_incident {
                                                    base_width + 0.85
                                                } else {
                                                    base_width
                                                };
                                                let dash = if edge.kind == TopologyEdgeKind::Exception
                                                {
                                                    Some("6 4")
                                                } else {
                                                    None
                                                };
                                                let marker_end = if edge.is_two_way {
                                                    Some("url(#af-topo-arrow-twoway)")
                                                } else if edge.has_arrow {
                                                    Some(edge_arrow_marker(edge.kind))
                                                } else {
                                                    None
                                                };
                                                let marker_start = if edge.is_two_way {
                                                    Some("url(#af-topo-arrow-twoway)")
                                                } else {
                                                    None
                                                };
                                                let opacity = if dimmed {
                                                    dim_opacity
                                                } else if is_dense && !edge.show_pill && !is_incident && hovered.is_none() && matches.is_none() {
                                                    if edge.kind == TopologyEdgeKind::Exception {
                                                        "0.95"
                                                    } else {
                                                        "0.72"
                                                    }
                                                } else {
                                                    "1"
                                                };

                                                // Two-way edges keep both arrowheads (a non-colour cue).
                                                let is_short = !edge.is_two_way
                                                    && is_short_topology_edge(
                                                        edge.x1, edge.y1, edge.x2, edge.y2,
                                                    );
                                                let is_bus = is_orthogonal_bus_path(&edge.path_d);

                                                view! {
                                                    <path
                                                        class="af-topo-edge"
                                                        class:af-topo-edge-incident=is_incident
                                                        class:af-topo-edge-short=is_short
                                                        class:af-topo-edge-bus=is_bus
                                                        data-dimmed=dimmed.then_some("true")
                                                        data-source=edge.source
                                                        data-target=edge.target
                                                        data-edge-kind=edge.kind.as_str()
                                                        d=edge.path_d
                                                        fill="none"
                                                        stroke=stroke
                                                        stroke-width=stroke_width
                                                        stroke-dasharray=dash
                                                        stroke-linecap="round"
                                                        stroke-linejoin="round"
                                                        marker-start=marker_start
                                                        marker-end=marker_end
                                                        opacity=opacity
                                                    />
                                                }
                                            })
                                            .collect_view()
                                    }}

                                    // Layer 3: Static inline rounded-sm pill labels on edges with show_pill
                                    {move || {
                                        let matches = matching_ids.get();
                                        let hovered = hovered_node.get();
                                        let current = layout.get();
                                        let anchored = layout_is_compact() && current.dense;
                                        let is_dense = current.dense;
                                        let edges_snapshot = current.edges;
                                        edges_snapshot
                                            .iter()
                                            .filter(|edge| edge.show_pill && !edge.label.is_empty())
                                            .filter_map(|edge| {
                                                let display_label = ui_t(&edge.label);
                                                let pill_width = fit_pill_width(&display_label, fit_content);
                                                let (label_x, label_y) = fit_pill_placement(
                                                    edge,
                                                    pill_width,
                                                    fit_content,
                                                    is_dense,
                                                    anchored,
                                                )?;
                                                let pill_border = edge_stroke_color(edge.kind);
                                                let is_incident = hovered.as_deref().is_some_and(|hid| {
                                                    hid == edge.source
                                                        || hid == edge.target
                                                        || (fit_content
                                                            && is_dense
                                                            && edges_snapshot.iter().any(|other| {
                                                                !other.show_pill
                                                                    && other.target == edge.target
                                                                    && other.label == edge.label
                                                                    && other.kind == edge.kind
                                                                    && (other.source == hid
                                                                        || other.target == hid)
                                                            }))
                                                });
                                                let dimmed = (hovered.is_some() && !is_incident)
                                                    || matches.as_ref().is_some_and(|set| {
                                                        !set.contains(&edge.source)
                                                            && !set.contains(&edge.target)
                                                    });

                                                Some(view! {
                                                    <g
                                                        class="af-topo-edge-pill"
                                                        class:af-topo-edge-pill-dimmed=dimmed
                                                        transform=format!(
                                                            "translate({},{})",
                                                            label_x, label_y
                                                        )
                                                    >
                                                        <rect
                                                            class="af-topo-edge-pill-rect"
                                                            x=-pill_width / 2.0
                                                            y="-11"
                                                            width=pill_width
                                                            height="22"
                                                            rx="4"
                                                            fill="var(--af-topo-pill-bg)"
                                                            stroke=pill_border
                                                            stroke-width="1.15"
                                                        />
                                                        <text
                                                            x="0"
                                                            y="0.5"
                                                            text-anchor="middle"
                                                            dominant-baseline="central"
                                                            fill="var(--af-topo-pill-fg)"
                                                            font-size="12"
                                                            font-weight="500"
                                                        >
                                                            {display_label}
                                                        </text>
                                                    </g>
                                                })
                                            })
                                            .collect_view()
                                    }}

                                    // Layer 4: Rich T3-style SVG node cards
                                    {move || {
                                        let matches = matching_ids.get();
                                        let current = layout.get();
                                        let is_dense = current.dense;
                                        current
                                            .nodes
                                            .into_iter()
                                            .map(|node| {
                                                let click_id = node.id.clone();
                                                let key_id = node.id.clone();
                                                let enter_id = node.id.clone();
                                                let leave_id = node.id.clone();
                                                let is_matched = matches
                                                    .as_ref()
                                                    .is_some_and(|set| set.contains(&node.id));
                                                let is_dimmed = matches
                                                    .as_ref()
                                                    .is_some_and(|set| !set.contains(&node.id));
                                                let card_body =
                                                    render_node_card(&node, is_dense, fit_content);

                                                view! {
                                                    <g
                                                        role="button"
                                                        tabindex="0"
                                                        aria-label=node.label.clone()
                                                        data-node-id=node.id.clone()
                                                        data-tier=node.tier.as_str()
                                                        class="af-topo-node"
                                                        class:af-topo-node-dimmed=is_dimmed
                                                        class:af-topo-node-matched=is_matched
                                                        transform=format!("translate({},{})", node.x, node.y)
                                                        on:pointerdown=move |event| {
                                                            // Fit-content touch: a drag that starts on a card
                                                            // still reaches the canvas, which pans only while
                                                            // zoomed (cards cover most of a zoomed canvas).
                                                            if !(fit_content
                                                                && event.pointer_type() == "touch")
                                                            {
                                                                event.stop_propagation();
                                                            }
                                                        }
                                                        on:mouseenter=move |_| {
                                                            hovered_node.set(Some(enter_id.clone()));
                                                        }
                                                        on:mouseleave=move |_| {
                                                            if hovered_node.get_untracked().as_deref()
                                                                == Some(leave_id.as_str())
                                                            {
                                                                hovered_node.set(None);
                                                            }
                                                        }
                                                        on:click=move |event| {
                                                            event.stop_propagation();
                                                            did_drag.set(false);
                                                            open_inspector(click_id.clone());
                                                        }
                                                        on:keydown=move |event| {
                                                            if matches!(
                                                                event.key().as_str(),
                                                                "Enter" | " " | "Spacebar"
                                                            ) {
                                                                event.prevent_default();
                                                                open_inspector(key_id.clone());
                                                            }
                                                        }
                                                    >
                                                        {card_body}
                                                    </g>
                                                }
                                            })
                                            .collect_view()
                                    }}

                                    // Layer 5: Hover-revealed edge pills for dense bus links and compact chips that
                                    // could not fit statically without touching a card (rendered on top of cards)
                                    {move || {
                                        hovered_node.get().map(|hid| {
                                            let current = layout.get();
                                            let anchored = layout_is_compact() && current.dense;
                                            let is_dense = current.dense;
                                            let mut shown_edges: HashSet<(String, String)> =
                                                HashSet::new();
                                            let mut shown_bundles: HashSet<(String, String)> =
                                                HashSet::new();
                                            for edge in current
                                                .edges
                                                .iter()
                                                .filter(|e| e.show_pill && !e.label.is_empty())
                                            {
                                                let display_label = ui_t(&edge.label);
                                                let pill_width =
                                                    fit_pill_width(&display_label, fit_content);
                                                if fit_pill_placement(
                                                    edge,
                                                    pill_width,
                                                    fit_content,
                                                    is_dense,
                                                    anchored,
                                                )
                                                .is_some()
                                                {
                                                    shown_edges.insert((
                                                        edge.source.clone(),
                                                        edge.target.clone(),
                                                    ));
                                                    shown_bundles.insert((
                                                        edge.target.clone(),
                                                        edge.label.clone(),
                                                    ));
                                                }
                                            }
                                            current
                                                .edges
                                                .into_iter()
                                                .filter(|edge| {
                                                    !edge.label.is_empty()
                                                        && (edge.source == hid
                                                            || edge.target == hid)
                                                        && !shown_edges.contains(&(
                                                            edge.source.clone(),
                                                            edge.target.clone(),
                                                        ))
                                                        && !(fit_content
                                                            && is_dense
                                                            && !edge.show_pill
                                                            && shown_bundles.contains(&(
                                                                edge.target.clone(),
                                                                edge.label.clone(),
                                                            )))
                                                })
                                                .take(6)
                                                .map(|edge| {
                                                    let display_label = ui_t(&edge.label);
                                                    let pill_width = if fit_content {
                                                        compact_edge_pill_width(&display_label)
                                                    } else {
                                                        ((display_label.chars().count() as f64)
                                                            * 7.0
                                                            + 20.0)
                                                            .max(52.0)
                                                    };
                                                    let pill_border = edge_stroke_color(edge.kind);
                                                    view! {
                                                        <g
                                                            class="af-topo-edge-pill"
                                                            transform=format!(
                                                                "translate({},{})",
                                                                edge.label_x, edge.label_y
                                                            )
                                                        >
                                                            <rect
                                                                class="af-topo-edge-pill-rect"
                                                                x=-pill_width / 2.0
                                                                y="-10.5"
                                                                width=pill_width
                                                                height="21"
                                                                rx="4"
                                                                fill="var(--af-topo-pill-bg)"
                                                                stroke=pill_border
                                                                stroke-width="1.25"
                                                            />
                                                            <text
                                                                x="0"
                                                                y="0.5"
                                                                text-anchor="middle"
                                                                dominant-baseline="central"
                                                                fill="var(--af-topo-pill-fg)"
                                                                font-size="11.5"
                                                                font-weight="500"
                                                            >
                                                                {display_label}
                                                            </text>
                                                        </g>
                                                    }
                                                })
                                                .collect_view()
                                        })
                                    }}
                                </g>
                            </svg>
                        </div>

                        // Bottom legend & segmented zoom bar inside the map frame
                        <div class="af-topology-footer">
                            <div class="af-topo-legend" aria-label=move || ui_t("Connections")>
                                <span class="af-topo-legend-item">
                                    <svg width="18" height="10" viewBox="0 0 18 10" aria-hidden="true">
                                        <line
                                            x1="1"
                                            y1="5"
                                            x2="17"
                                            y2="5"
                                            stroke="var(--af-topo-active-edge)"
                                            stroke-width="2"
                                            stroke-linecap="round"
                                        />
                                    </svg>
                                    {move || ui_t("Active")}
                                </span>
                                <span class="af-topo-legend-item">
                                    <svg width="18" height="10" viewBox="0 0 18 10" aria-hidden="true">
                                        <line
                                            x1="1"
                                            y1="5"
                                            x2="17"
                                            y2="5"
                                            stroke="var(--af-topo-standby-edge)"
                                            stroke-width="1.6"
                                            stroke-linecap="round"
                                        />
                                    </svg>
                                    {move || ui_t("Standby")}
                                </span>
                                <span class="af-topo-legend-item">
                                    <svg width="18" height="10" viewBox="0 0 18 10" aria-hidden="true">
                                        <line
                                            x1="1"
                                            y1="5"
                                            x2="17"
                                            y2="5"
                                            stroke="var(--af-topo-exception-edge)"
                                            stroke-width="1.8"
                                            stroke-dasharray="4 3"
                                            stroke-linecap="round"
                                        />
                                    </svg>
                                    {move || ui_t("Exceptions")}
                                </span>
                                <span class="af-topo-legend-item">
                                    <svg width="20" height="10" viewBox="0 0 20 10" aria-hidden="true">
                                        <line
                                            x1="1"
                                            y1="5"
                                            x2="14"
                                            y2="5"
                                            stroke="var(--af-topo-subtitle-fg)"
                                            stroke-width="1.6"
                                            stroke-linecap="round"
                                        />
                                        <path
                                            d="M 12 2 L 18 5 L 12 8 Z"
                                            fill="var(--af-topo-subtitle-fg)"
                                        />
                                    </svg>
                                    {move || ui_t("Link")}
                                </span>
                                <span class="af-topo-legend-item">
                                    <svg width="22" height="10" viewBox="0 0 22 10" aria-hidden="true">
                                        <path
                                            d="M 7 2 L 1.5 5 L 7 8 Z"
                                            fill="var(--af-topo-twoway-edge)"
                                        />
                                        <line
                                            x1="6"
                                            y1="5"
                                            x2="16"
                                            y2="5"
                                            stroke="var(--af-topo-twoway-edge)"
                                            stroke-width="1.6"
                                        />
                                        <path
                                            d="M 15 2 L 20.5 5 L 15 8 Z"
                                            fill="var(--af-topo-twoway-edge)"
                                        />
                                    </svg>
                                    {move || ui_t("Two-way")}
                                </span>
                                {fit_content.then(|| {
                                    view! {
                                        <span class="af-topo-legend-item af-topo-caption af-topo-caption--inline tabular-nums">
                                            {caption_text}
                                        </span>
                                        <Show when=move || hidden_right.get()>
                                            <span class="af-topo-legend-item af-topo-scroll-cue">
                                                {move || ui_t("Scroll for more")}
                                                <span aria-hidden="true">"→"</span>
                                            </span>
                                        </Show>
                                    }
                                })}
                            </div>

                            <div class="af-topo-zoom-group">
                                <button
                                    type="button"
                                    class="af-topo-zoom-btn obs-inline-action"
                                    aria-label=move || ui_t("Zoom out")
                                    title=move || ui_t("Zoom out")
                                    on:click=move |_| zoom.update(|z| *z = (*z / 1.2).max(0.4))
                                >
                                    "−"
                                </button>
                                <button
                                    type="button"
                                    class="af-topo-zoom-btn obs-inline-action"
                                    aria-label=move || ui_t("Zoom in")
                                    title=move || ui_t("Zoom in")
                                    on:click=move |_| zoom.update(|z| *z = (*z * 1.2).min(4.0))
                                >
                                    "+"
                                </button>
                                <button
                                    type="button"
                                    class="af-topo-zoom-btn obs-inline-action"
                                    aria-label=move || ui_t("Reset view")
                                    title=move || ui_t("Reset view")
                                    on:click=move |_| {
                                        zoom.set(1.0);
                                        pan.set((0.0, 0.0));
                                    }
                                >
                                    <svg
                                        width="14"
                                        height="14"
                                        viewBox="0 0 16 16"
                                        fill="none"
                                        stroke="currentColor"
                                        stroke-width="1.6"
                                        stroke-linecap="round"
                                        stroke-linejoin="round"
                                        aria-hidden="true"
                                    >
                                        <path d="M 2.5 6 L 2.5 2.5 L 6 2.5" />
                                        <path d="M 10 2.5 L 13.5 2.5 L 13.5 6" />
                                        <path d="M 13.5 10 L 13.5 13.5 L 10 13.5" />
                                        <path d="M 6 13.5 L 2.5 13.5 L 2.5 10" />
                                    </svg>
                                </button>
                            </div>
                        </div>
                    </Show>
                </crate::TabPanel>
            </div>

            // Compact footer metadata caption below the map frame (like "4 machines · 8 links").
            // When `fit_content` is enabled, Map mode renders the caption inline inside `.af-topo-legend`.
            <Show when=move || !fit_content || mode.get() != "graph">
                <p class="af-topo-caption text-xs text-[var(--af-fg-muted)] mt-2.5 tabular-nums">
                    {caption_text}
                </p>
            </Show>

            // Upgraded Service Inspector modal with status badge, tier, links, and raw payload
            <crate::Modal open=inspector title="Service inspector">
                {move || {
                    let target_id = selected_id.get()?;
                    let current = layout.get();
                    let node = current
                        .nodes
                        .iter()
                        .find(|candidate| candidate.id == target_id)?
                        .clone();
                    let incoming_peers: Vec<(String, String)> = current
                        .edges
                        .iter()
                        .filter_map(|edge| {
                            if edge.target == node.id {
                                let label = current
                                    .nodes
                                    .iter()
                                    .find(|n| n.id == edge.source)
                                    .map(|n| n.label.clone())
                                    .unwrap_or_else(|| edge.source.clone());
                                Some((edge.source.clone(), label))
                            } else if edge.is_two_way && edge.source == node.id {
                                let label = current
                                    .nodes
                                    .iter()
                                    .find(|n| n.id == edge.target)
                                    .map(|n| n.label.clone())
                                    .unwrap_or_else(|| edge.target.clone());
                                Some((edge.target.clone(), label))
                            } else {
                                None
                            }
                        })
                        .collect();
                    let outgoing_peers: Vec<(String, String)> = current
                        .edges
                        .iter()
                        .filter_map(|edge| {
                            if edge.source == node.id {
                                let label = current
                                    .nodes
                                    .iter()
                                    .find(|n| n.id == edge.target)
                                    .map(|n| n.label.clone())
                                    .unwrap_or_else(|| edge.target.clone());
                                Some((edge.target.clone(), label))
                            } else if edge.is_two_way && edge.target == node.id {
                                let label = current
                                    .nodes
                                    .iter()
                                    .find(|n| n.id == edge.source)
                                    .map(|n| n.label.clone())
                                    .unwrap_or_else(|| edge.source.clone());
                                Some((edge.source.clone(), label))
                            } else {
                                None
                            }
                        })
                        .collect();
                    let payload = services.with(|rows| {
                        rows.iter()
                            .find(|(key, _)| *key == node.id)
                            .map(|(_, value)| {
                                serde_json::to_string_pretty(value).unwrap_or_default()
                            })
                            .unwrap_or_default()
                    });
                    let has_connections = !incoming_peers.is_empty() || !outgoing_peers.is_empty();
                    let details_text = if node.details.is_empty() {
                        localize_card_subtitle(&node)
                    } else {
                        node.details.clone()
                    };

                    Some(view! {
                        <div class="space-y-4 af-topo-inspector">
                            <div class="flex flex-wrap items-start justify-between gap-3">
                                <div class="min-w-0">
                                    <p class="text-base font-semibold text-[var(--af-fg-primary)]">
                                        {node.label.clone()}
                                    </p>
                                    <p class="text-xs text-[var(--af-fg-muted)] mt-0.5">
                                        {format!("{} · {}", node.service_id, node.status)}
                                    </p>
                                </div>
                                <div class="flex flex-wrap items-center gap-1.5">
                                    <crate::Badge
                                        label=group_key(node.group)
                                        tone=group_badge_tone(node.group)
                                    />
                                    <crate::Badge label=node.tier.label_key() tone="neutral" />
                                </div>
                            </div>

                            <div class="grid gap-x-8 gap-y-3 sm:grid-cols-2 text-xs">
                                <div>
                                    <p class="text-[var(--af-fg-muted)]">{move || ui_t("Tier")}</p>
                                    <p class="font-medium text-[var(--af-fg-primary)] mt-0.5">
                                        {move || ui_t(node.tier.label_key())}
                                    </p>
                                </div>
                                <div>
                                    <p class="text-[var(--af-fg-muted)]">{move || ui_t("Details")}</p>
                                    <p class="font-medium text-[var(--af-fg-primary)] mt-0.5 break-words">
                                        {details_text}
                                    </p>
                                </div>
                            </div>

                            <div class="space-y-2">
                                <h3 class="af-caps">
                                    {move || ui_t("Connections")}
                                </h3>
                                {if !has_connections {
                                    view! {
                                        <p class="text-xs text-[var(--af-fg-muted)]">
                                            {move || ui_t("No connections")}
                                        </p>
                                    }
                                        .into_any()
                                } else {
                                    view! {
                                        <div class="space-y-2 text-xs">
                                            {(!incoming_peers.is_empty()).then(|| {
                                                view! {
                                                    <div class="flex flex-wrap items-center gap-1.5">
                                                        <span class="text-[var(--af-fg-muted)] mr-1">
                                                            {move || ui_t("Incoming")} ":"
                                                        </span>
                                                        {incoming_peers
                                                            .into_iter()
                                                            .map(|(peer_id, peer_label)| {
                                                                view! {
                                                                    <button
                                                                        type="button"
                                                                        class="af-btn"
                                                                        on:click=move |_| {
                                                                            selected_id.set(Some(peer_id.clone()));
                                                                        }
                                                                    >
                                                                        {peer_label}
                                                                    </button>
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </div>
                                                }
                                            })}
                                            {(!outgoing_peers.is_empty()).then(|| {
                                                view! {
                                                    <div class="flex flex-wrap items-center gap-1.5">
                                                        <span class="text-[var(--af-fg-muted)] mr-1">
                                                            {move || ui_t("Outgoing")} ":"
                                                        </span>
                                                        {outgoing_peers
                                                            .into_iter()
                                                            .map(|(peer_id, peer_label)| {
                                                                view! {
                                                                    <button
                                                                        type="button"
                                                                        class="af-btn"
                                                                        on:click=move |_| {
                                                                            selected_id.set(Some(peer_id.clone()));
                                                                        }
                                                                    >
                                                                        {peer_label}
                                                                    </button>
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </div>
                                                }
                                            })}
                                        </div>
                                    }
                                        .into_any()
                                }}
                            </div>

                            <div class="space-y-1.5">
                                <h3 class="af-caps">
                                    {move || ui_t("Payload")}
                                </h3>
                                <pre class="af-code obs-scroller text-xs p-3">
                                    {payload}
                                </pre>
                            </div>
                        </div>
                    })
                }}
            </crate::Modal>
        </div>
    }
}

fn render_node_card(node: &TopologyCardNode, dense: bool, fit_content: bool) -> AnyView {
    let half_w = node.width / 2.0;
    let half_h = node.height / 2.0;
    let is_exception = node.group == ServiceGroup::Exception;
    let is_stopped = node.group == ServiceGroup::Stopped;
    let is_core = node.group == ServiceGroup::Core;
    let status_color = node_status_color(node);

    match node.tier {
        TopologyTier::Gateway => {
            let icon_x = if fit_content {
                -half_w + 12.0
            } else {
                -half_w + 18.0
            };
            let text_x = if fit_content {
                -half_w + 34.0
            } else {
                -half_w + 44.0
            };
            let right_pad = if fit_content { 8.0 } else { 10.0 };
            let max_text_px = (node.width - (text_x + half_w) - right_pad).max(40.0);
            let title =
                format_node_card_text(&node.label, fit_content, 20, max_text_px, 13.0, true);
            let icon = node.icon;
            view! {
                <rect
                    x=-half_w
                    y=-half_h
                    width=node.width
                    height=node.height
                    rx="4"
                    class="af-topo-card-rect"
                    class:af-topo-card-rect-exception=is_exception
                    class:af-topo-card-rect-stopped=is_stopped
                />
                <g transform=format!("translate({}, -9)", icon_x)>
                    {render_topology_icon(icon)}
                </g>
                <text
                    class="af-topo-node-title"
                    x=text_x
                    y="0.5"
                    text-anchor="start"
                    dominant-baseline="central"
                    fill="var(--af-topo-title-fg)"
                    font-size="13"
                    font-weight="600"
                >
                    {title}
                </text>
            }
            .into_any()
        }
        TopologyTier::Service => {
            let icon = node.icon;
            let well_size = if dense { 32.0 } else { 36.0 };
            let well_x = -half_w + if dense { 12.0 } else { 14.0 };
            let well_y = -well_size / 2.0;
            let icon_offset = (well_size - 18.0) / 2.0;
            let text_x = well_x + well_size + 12.0;
            let title_y = if dense { "-8" } else { "-7" };
            let subtitle_y = if dense { "10" } else { "13" };
            let title_size = if dense { "12.5" } else { "13" };
            let subtitle_size = if dense { "11.5" } else { "12" };
            let show_plus = !dense || node.outgoing_count > 0;
            let plus_r = if dense { 9.5 } else { 11.0 };
            let plus_arm = if dense { 3.6 } else { 4.2 };
            let text_left_inset = text_x + half_w;
            let right_clearance = if show_plus { plus_r + 6.0 } else { 10.0 };
            let max_text_px = (node.width - text_left_inset - right_clearance).max(40.0);
            let title =
                format_node_card_text(&node.label, fit_content, 19, max_text_px, 13.0, true);
            let raw_subtitle = localize_card_subtitle(node);
            let subtitle =
                format_node_card_text(&raw_subtitle, fit_content, 21, max_text_px, 12.0, false);
            let dash = if is_stopped { Some("4 3") } else { None };
            view! {
                <rect
                    x=-half_w
                    y=-half_h
                    width=node.width
                    height=node.height
                    rx="4"
                    stroke-dasharray=dash
                    class="af-topo-card-rect"
                    class:af-topo-card-rect-exception=is_exception
                    class:af-topo-card-rect-stopped=is_stopped
                />
                {(is_core && !is_exception).then(|| {
                    view! {
                        <rect
                            class="af-topo-core-bar"
                            x=-half_w
                            y=-half_h + 6.0
                            width="2.5"
                            height=node.height - 12.0
                            rx="1.25"
                            fill="var(--af-topo-core)"
                        />
                    }
                })}
                // Left rounded-sm icon well + bottom-right status dot with card-bg cutout ring
                <rect
                    class="af-topo-icon-well"
                    x=well_x
                    y=well_y
                    width=well_size
                    height=well_size
                    rx="4"
                    fill="var(--af-topo-icon-well-bg)"
                    stroke="var(--af-topo-icon-well-border)"
                    stroke-width="1"
                />
                <g transform=format!("translate({}, -9)", well_x + icon_offset)>
                    {render_topology_icon(icon)}
                </g>
                <circle
                    cx=well_x + well_size - 1.0
                    cy=well_y + well_size - 1.0
                    r="4.2"
                    fill=status_color
                    stroke="var(--af-topo-card-bg)"
                    stroke-width="2"
                />
                <text
                    class="af-topo-node-title"
                    x=text_x
                    y=title_y
                    text-anchor="start"
                    dominant-baseline="central"
                    fill="var(--af-topo-title-fg)"
                    font-size=title_size
                    font-weight="600"
                >
                    {title}
                </text>
                <text
                    class="af-topo-node-subtitle"
                    x=text_x
                    y=subtitle_y
                    text-anchor="start"
                    dominant-baseline="central"
                    fill="var(--af-topo-subtitle-fg)"
                    font-size=subtitle_size
                    font-weight="400"
                >
                    {subtitle}
                </text>
                // Right-edge circular "+" connector badge (classic single-col mode or nodes with outgoing links)
                {show_plus.then(|| {
                    view! {
                        <circle
                            cx=half_w
                            cy="0"
                            r=plus_r
                            class="af-topo-plus-circle"
                            stroke="var(--af-topo-canvas-bg)"
                            stroke-width="1.5"
                        />
                        <path
                            d=format!(
                                "M {x} -{arm} L {x} {arm} M {x1} 0 L {x2} 0",
                                x = half_w,
                                arm = plus_arm,
                                x1 = half_w - plus_arm,
                                x2 = half_w + plus_arm
                            )
                            stroke="#ffffff"
                            stroke-width="1.75"
                            stroke-linecap="round"
                        />
                    }
                })}
            }
            .into_any()
        }
        TopologyTier::Dependency => {
            let ring_x = if fit_content {
                -half_w + 14.0
            } else {
                -half_w + 20.0
            };
            let text_x = if fit_content {
                -half_w + 26.0
            } else {
                -half_w + 36.0
            };
            // fit_content: a compact 4-bar meter sits in the title row only, so the sublabel can
            // run the full card width. v1 keeps the tall meter spanning both rows.
            let meter = DependencyMeter::for_card(half_w, fit_content);
            let bar_base_x = meter.base_x;
            let max_text_px = (bar_base_x - text_x - 6.0).max(40.0);
            let max_subtitle_px = if fit_content {
                (half_w - 6.0 - text_x).max(40.0)
            } else {
                max_text_px
            };
            let title =
                format_node_card_text(&node.label, fit_content, 18, max_text_px, 13.0, true);
            let raw_subtitle = localize_card_subtitle(node);
            let subtitle =
                format_node_card_text(&raw_subtitle, fit_content, 20, max_subtitle_px, 12.0, false);
            let dash = if node.dashed_border {
                Some("4 3")
            } else {
                None
            };
            let bars = node.signal_bars.min(4);
            let lit_color = if is_exception || bars == 1 {
                "var(--af-topo-signal-error)"
            } else if bars == 2 {
                "var(--af-topo-signal-warn)"
            } else {
                "var(--af-topo-signal-healthy)"
            };
            let bar_bottom_y = meter.bottom_y;
            let bar_heights = meter.heights;

            view! {
                <rect
                    x=-half_w
                    y=-half_h
                    width=node.width
                    height=node.height
                    rx="4"
                    stroke-dasharray=dash
                    class="af-topo-card-rect"
                    class:af-topo-card-rect-exception=is_exception
                />
                // Left hollow status ring (mirrors T3 Linked machine status ring)
                <circle
                    cx=ring_x
                    cy="0"
                    r="5.5"
                    fill="none"
                    stroke=status_color
                    stroke-width="1.8"
                />
                {(!node.dashed_border).then(|| {
                    view! { <circle cx=ring_x cy="0" r="2" fill=status_color /> }
                })}
                <text
                    class="af-topo-node-title"
                    x=text_x
                    y="-7"
                    text-anchor="start"
                    dominant-baseline="central"
                    fill="var(--af-topo-title-fg)"
                    font-size="13"
                    font-weight="600"
                >
                    {title}
                </text>
                <text
                    class="af-topo-node-subtitle"
                    x=text_x
                    y="12"
                    text-anchor="start"
                    dominant-baseline="central"
                    fill="var(--af-topo-subtitle-fg)"
                    font-size="12"
                    font-weight="400"
                >
                    {subtitle}
                </text>
                // Right-aligned 4-bar health / signal meter
                {bar_heights
                    .into_iter()
                    .enumerate()
                    .map(|(index, h)| {
                        let fill = if (index as u8) < bars {
                            lit_color
                        } else {
                            "var(--af-topo-signal-unlit)"
                        };
                        view! {
                            <rect
                                x=bar_base_x + (index as f64) * meter.step
                                y=bar_bottom_y - h
                                width=meter.bar_width
                                height=h
                                rx=meter.radius
                                fill=fill
                            />
                        }
                    })
                    .collect_view()}
            }
            .into_any()
        }
    }
}

/// Geometry of the Dependency card's 4-bar signal meter (card-centred coordinates).
#[derive(Clone, Copy, Debug, PartialEq)]
struct DependencyMeter {
    base_x: f64,
    bottom_y: f64,
    heights: [f64; 4],
    bar_width: f64,
    step: f64,
    radius: f64,
}

impl DependencyMeter {
    fn for_card(half_w: f64, fit_content: bool) -> Self {
        if fit_content {
            // 14.5px wide, 10px from the right edge, bottom-aligned with the title row.
            Self {
                base_x: half_w - 10.0 - (3.0 * 4.0 + 2.5),
                bottom_y: -2.5,
                heights: [3.0, 5.5, 8.0, 10.5],
                bar_width: 2.5,
                step: 4.0,
                radius: 1.0,
            }
        } else {
            Self {
                base_x: half_w - 36.0,
                bottom_y: 9.0,
                heights: [5.0, 9.0, 13.0, 17.0],
                bar_width: 3.6,
                step: 6.0,
                radius: 1.4,
            }
        }
    }
}

fn render_topology_icon(icon: TopologyIconKind) -> AnyView {
    match icon {
        TopologyIconKind::Gateway => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.5"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <rect x="1.5" y="2.5" width="15" height="13" rx="2.5" />
                <line x1="1.5" y1="6.5" x2="16.5" y2="6.5" />
                <circle cx="4.5" cy="4.5" r="0.6" fill="var(--af-topo-icon-fg)" stroke="none" />
                <circle cx="7" cy="4.5" r="0.6" fill="var(--af-topo-icon-fg)" stroke="none" />
            </g>
        }
        .into_any(),
        TopologyIconKind::Api => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.45"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <rect x="2" y="2.5" width="14" height="5.5" rx="1.5" />
                <rect x="2" y="10" width="14" height="5.5" rx="1.5" />
                <circle cx="5" cy="5.25" r="0.7" fill="var(--af-topo-icon-fg)" stroke="none" />
                <circle cx="5" cy="12.75" r="0.7" fill="var(--af-topo-icon-fg)" stroke="none" />
                <line x1="8" y1="5.25" x2="13.5" y2="5.25" />
                <line x1="8" y1="12.75" x2="13.5" y2="12.75" />
            </g>
        }
        .into_any(),
        TopologyIconKind::Runner => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.5"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <rect x="2" y="2.5" width="14" height="13" rx="2.5" />
                <path d="M 5.5 7 L 8.5 9.5 L 5.5 12" />
                <line x1="10" y1="12" x2="13" y2="12" />
            </g>
        }
        .into_any(),
        TopologyIconKind::Database => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.45"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <ellipse cx="9" cy="4.5" rx="6" ry="2.2" />
                <path d="M 3 4.5 L 3 13.5 C 3 14.7 5.7 15.7 9 15.7 C 12.3 15.7 15 14.7 15 13.5 L 15 4.5" />
                <path d="M 3 9 C 3 10.2 5.7 11.2 9 11.2 C 12.3 11.2 15 10.2 15 9" />
            </g>
        }
        .into_any(),
        TopologyIconKind::Media => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.5"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <rect x="2" y="3" width="14" height="12" rx="2.5" />
                <path d="M 7.5 6.5 L 12 9 L 7.5 11.5 Z" fill="var(--af-topo-icon-fg)" stroke="none" />
            </g>
        }
        .into_any(),
        TopologyIconKind::Network => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.45"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <circle cx="9" cy="9" r="6.5" />
                <line x1="2.8" y1="9" x2="15.2" y2="9" />
                <path d="M 9 2.5 C 11.2 4.8 11.2 13.2 9 15.5 C 6.8 13.2 6.8 4.8 9 2.5" />
            </g>
        }
        .into_any(),
        TopologyIconKind::Cloud => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.45"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <path d="M 5.2 13.8 L 13.2 13.8 C 14.9 13.8 16.2 12.5 16.2 10.9 C 16.2 9.4 15.1 8.2 13.6 8 C 13.1 5.6 11.1 4 8.7 4 C 6.1 4 4.1 6 3.9 8.5 C 2.6 8.9 1.8 10 1.8 11.3 C 1.8 12.7 3.3 13.8 5.2 13.8 Z" />
            </g>
        }
        .into_any(),
        TopologyIconKind::Service => view! {
            <g
                fill="none"
                stroke="var(--af-topo-icon-fg)"
                stroke-width="1.45"
                stroke-linecap="round"
                stroke-linejoin="round"
            >
                <path d="M 9 2.2 L 15 5.5 L 15 12.5 L 9 15.8 L 3 12.5 L 3 5.5 Z" />
                <path d="M 3 5.5 L 9 8.8 L 15 5.5 M 9 8.8 L 9 15.8" />
            </g>
        }
        .into_any(),
    }
}

fn node_status_color(node: &TopologyCardNode) -> &'static str {
    match node.group {
        ServiceGroup::Exception => "var(--af-topo-exception)",
        ServiceGroup::Stopped => "var(--af-topo-stopped)",
        ServiceGroup::Active => "var(--af-topo-active)",
        ServiceGroup::Core => {
            if matches!(
                node.status.to_lowercase().as_str(),
                "running" | "active" | "healthy" | "ok" | "online"
            ) {
                "var(--af-topo-active)"
            } else if matches!(
                node.status.to_lowercase().as_str(),
                "stopped" | "inactive" | "disabled" | "offline"
            ) {
                "var(--af-topo-stopped)"
            } else {
                "var(--af-topo-core)"
            }
        }
        ServiceGroup::Other => "var(--af-topo-stopped)",
    }
}

fn edge_stroke_color(kind: TopologyEdgeKind) -> &'static str {
    match kind {
        TopologyEdgeKind::Active => "var(--af-topo-active-edge)",
        TopologyEdgeKind::Standby => "var(--af-topo-standby-edge)",
        TopologyEdgeKind::Exception => "var(--af-topo-exception-edge)",
        TopologyEdgeKind::TwoWay => "var(--af-topo-twoway-edge)",
    }
}

fn edge_stroke_width(kind: TopologyEdgeKind) -> f64 {
    match kind {
        TopologyEdgeKind::Active => 1.85,
        TopologyEdgeKind::Standby => 1.4,
        TopologyEdgeKind::Exception => 2.0,
        TopologyEdgeKind::TwoWay => 2.2,
    }
}

fn edge_arrow_marker(kind: TopologyEdgeKind) -> &'static str {
    match kind {
        TopologyEdgeKind::Active => "url(#af-topo-arrow-active)",
        TopologyEdgeKind::Standby => "url(#af-topo-arrow-standby)",
        TopologyEdgeKind::Exception => "url(#af-topo-arrow-exception)",
        TopologyEdgeKind::TwoWay => "url(#af-topo-arrow-twoway)",
    }
}

fn localize_card_subtitle(node: &TopologyCardNode) -> String {
    if node.tier == TopologyTier::Service {
        if node.outgoing_count == 1 {
            return ui_t("1 link out");
        } else if node.outgoing_count > 1 {
            let count = node.outgoing_count.to_string();
            return ui_t_with("{count} links out", &[("count", count.as_str())]);
        } else if node.subtitle == "No links out" {
            return ui_t("No links out");
        }
    }
    if node.subtitle == "Gateway" || node.subtitle == "Degraded" {
        return ui_t(&node.subtitle);
    }
    node.subtitle.clone()
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars < 2 {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}

fn char_advance_em(ch: char) -> f64 {
    match ch {
        'i' | 'l' | 'I' | '|' | '!' | '.' | ',' | ':' | ';' | '\'' | '`' | '·' => 0.27,
        ' ' => 0.26,
        'f' | 'j' | 'r' | 't' | '(' | ')' | '-' | '/' | '[' | ']' => 0.36,
        '1' | '"' => 0.45,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 0.85,
        '…' => 0.78,
        c if (c as u32) >= 0x2E80 => 1.0,
        c if c.is_uppercase() => 0.68,
        c if c.is_ascii_digit() => 0.58,
        _ => 0.54,
    }
}

// Only fit-content cards use the measured-width estimator (v1 truncates by character count).
// Rendered AF Inter in Chromium implies x1.061 / x1.055 at 13px 600 ("Af Transcode Worker",
// "AetherFlow Runner") and x1.049 / x1.027 at 12px 400 ("Privileged socket daemon",
// "Distributed FFmpeg dispatcher"); the scales keep a ~3-6% safety margin above that.
const INTER_BOLD_SCALE: f64 = 1.12;
const INTER_REGULAR_SCALE: f64 = 1.08;

fn estimate_inter_text_width(text: &str, font_size: f64, bold: bool) -> f64 {
    let scale = if bold {
        INTER_BOLD_SCALE
    } else {
        INTER_REGULAR_SCALE
    };
    text.chars().map(char_advance_em).sum::<f64>() * font_size * scale
}

fn truncate_label_to_width(text: &str, max_px: f64, font_size: f64, bold: bool) -> String {
    if !max_px.is_finite() || max_px <= 0.0 || !font_size.is_finite() || font_size <= 0.0 {
        return text.to_string();
    }
    if estimate_inter_text_width(text, font_size, bold) <= max_px {
        return text.to_string();
    }
    let scale = if bold {
        INTER_BOLD_SCALE
    } else {
        INTER_REGULAR_SCALE
    };
    let ellipsis_px = char_advance_em('…') * font_size * scale;
    let budget = (max_px - ellipsis_px).max(0.0);
    let mut out = String::new();
    let mut used = 0.0;
    for ch in text.chars() {
        let w = char_advance_em(ch) * font_size * scale;
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

fn format_node_card_text(
    text: &str,
    fit_content: bool,
    v1_max_chars: usize,
    max_px: f64,
    font_size: f64,
    bold: bool,
) -> String {
    if fit_content {
        truncate_label_to_width(text, max_px, font_size, bold)
    } else {
        truncate_label(text, v1_max_chars)
    }
}

const SHORT_EDGE_ARROW_HIDE_THRESHOLD_PX: f64 = 24.0;

fn is_short_topology_edge(x1: f64, y1: f64, x2: f64, y2: f64) -> bool {
    let dist = (x2 - x1).hypot(y2 - y1);
    dist.is_finite() && dist < SHORT_EDGE_ARROW_HIDE_THRESHOLD_PX
}

fn group_key(group: ServiceGroup) -> &'static str {
    match group {
        ServiceGroup::Core => "Overview.corePlatformCount",
        ServiceGroup::Active => "Overview.runningCount",
        ServiceGroup::Other => "Other services",
        ServiceGroup::Stopped => "Overview.stoppedCount",
        ServiceGroup::Exception => "Overview.exceptionsCount",
    }
}

fn group_badge_tone(group: ServiceGroup) -> &'static str {
    match group {
        ServiceGroup::Core => "violet",
        ServiceGroup::Active => "success",
        ServiceGroup::Stopped => "muted",
        ServiceGroup::Exception => "danger",
        ServiceGroup::Other => "neutral",
    }
}

/// UI v2 fit-content legibility floor. Node titles render at 13px and sublabels at 12px, so
/// this scale keeps them at >= 12.0px and >= 11.0px on screen.
pub const TOPOLOGY_FIT_MIN_SCALE: f64 = 0.924;

/// Narrowest canvas (CSS px) that shows a fit-content map at the legibility floor.
fn topology_fit_floor_width(natural_width: f64) -> Option<f64> {
    (natural_width.is_finite() && natural_width > 0.0)
        .then(|| (natural_width * TOPOLOGY_FIT_MIN_SCALE * 10.0).ceil() / 10.0)
}

/// Canvas width a `fit_content` [`AppTopologyMap`] needs to show these services whole at the
/// compact legibility floor (used for the Map/List default; the map chooses roomy spacing when the
/// measured canvas allows it). `None` without services.
pub fn topology_fit_min_canvas_width(
    services: &[(String, Value)],
    links: &[(String, String)],
) -> Option<f64> {
    if services.is_empty() {
        return None;
    }
    let layout = compute_tiered_topology_layout_with(services, links, fit_layout_options(true));
    topology_fit_floor_width(layout.width)
}

/// v1 class strings are unchanged; fit-content maps drop `touch-none` so the v2 skin can hand
/// touch panning to the scrolling canvas wrap and the page.
fn topology_map_class(dense: bool, dragging: bool, fit_content: bool) -> &'static str {
    match (fit_content, dense, dragging) {
        (false, true, true) => "af-topology-map af-topology-map-dense is-dragging touch-none",
        (false, true, false) => "af-topology-map af-topology-map-dense touch-none",
        (false, false, true) => "af-topology-map is-dragging touch-none",
        (false, false, false) => "af-topology-map touch-none",
        (true, true, true) => "af-topology-map af-topology-map-dense is-dragging",
        (true, true, false) => "af-topology-map af-topology-map-dense",
        (true, false, true) => "af-topology-map is-dragging",
        (true, false, false) => "af-topology-map",
    }
}

/// A mostly horizontal wheel/trackpad gesture, or Shift+wheel, scrolls a fit-content canvas.
fn wheel_scrolls_fit_canvas(delta_x: f64, delta_y: f64, shift: bool) -> bool {
    shift || delta_x.abs() > delta_y.abs()
}

fn canvas_hides_content_right(scroll_left: f64, client_width: f64, scroll_width: f64) -> bool {
    scroll_width - client_width - scroll_left > 1.0
}

/// Corridor bus routes are drawn with straight `L` runs; S-curves are a single cubic.
fn is_orthogonal_bus_path(path_d: &str) -> bool {
    path_d.contains(" L ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ListStatusLabel {
    Key(&'static str),
    Raw(String),
}

fn status_label_from_raw(status: &str) -> ListStatusLabel {
    let trimmed = status.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") {
        ListStatusLabel::Key("Unknown")
    } else {
        ListStatusLabel::Raw(af_web_core::format::humanize_identifier(trimmed))
    }
}

/// UI v2 List status: `(label, af-v2-dot tone)` for a dot-plus-text status on every row.
/// Core rows show their own running/stopped/transitional health in the status track while their
/// "Core platform" badge sits beside the service title; Other rows render their own humanized
/// status (or "Unknown") rather than the plural group label; Exceptions read in the singular
/// ("Degraded" when running/active/degraded, "Failed" otherwise).
fn list_row_status(node: &TopologyCardNode) -> (ListStatusLabel, &'static str) {
    match node.group {
        ServiceGroup::Active => (ListStatusLabel::Key(group_key(node.group)), "ok"),
        ServiceGroup::Stopped => (ListStatusLabel::Key(group_key(node.group)), "muted"),
        ServiceGroup::Exception => {
            let status = node.status.to_ascii_lowercase();
            let key = if matches!(status.as_str(), "running" | "active" | "degraded") {
                "Degraded"
            } else {
                "Failed"
            };
            (ListStatusLabel::Key(key), "bad")
        }
        ServiceGroup::Core => {
            let status = node.status.to_ascii_lowercase();
            if matches!(
                status.as_str(),
                "running" | "active" | "healthy" | "ok" | "online"
            ) {
                (ListStatusLabel::Key("Overview.runningCount"), "ok")
            } else if matches!(
                status.as_str(),
                "stopped" | "inactive" | "disabled" | "offline"
            ) {
                (ListStatusLabel::Key("Overview.stoppedCount"), "muted")
            } else {
                (status_label_from_raw(&node.status), "muted")
            }
        }
        ServiceGroup::Other => (status_label_from_raw(&node.status), "muted"),
    }
}

/// Default tier spacing below this many px over the roomy floor stays compact once compact,
/// so a classic scrollbar toggling near the threshold cannot flip the layout while still letting a
/// 1280 -> 1440 resize (1093.9px canvas against the 1083.0px roomy floor) return to roomy.
const FIT_SPACING_HYSTERESIS_PX: f64 = 8.0;

/// `fit_content` layout options: snapped bus runs always; compact gutters when asked.
fn fit_layout_options(compact: bool) -> TopologyLayoutOptions {
    TopologyLayoutOptions {
        compact,
        snap_runs: true,
    }
}

/// Spacing choice for a `fit_content` map: roomy (`Some(false)`) when the canvas is at least the
/// roomy layout's legibility floor, compact (`Some(true)`) otherwise. Once compact, switching back
/// needs `FIT_SPACING_HYSTERESIS_PX` more. `None` until the canvas is measured.
fn fit_layout_uses_compact(
    canvas_width: Option<f64>,
    roomy_floor: Option<f64>,
    previous: Option<bool>,
) -> Option<bool> {
    let canvas = canvas_width.filter(|w| w.is_finite() && *w > 0.0)?;
    let Some(floor) = roomy_floor.filter(|f| f.is_finite() && *f > 0.0) else {
        return Some(previous.unwrap_or(true));
    };
    let needed = if previous == Some(true) {
        floor + FIT_SPACING_HYSTERESIS_PX
    } else {
        floor
    };
    Some(canvas < needed)
}

/// Default fit view: no zoom and no pan. Touch scrolls natively only there.
fn fit_view_is_default(zoom: f64, pan: (f64, f64)) -> bool {
    (zoom - 1.0).abs() < 1e-6 && pan.0.abs() < 1e-6 && pan.1.abs() < 1e-6
}

fn fit_pill_width(display_label: &str, fit_content: bool) -> f64 {
    if fit_content {
        compact_edge_pill_width(display_label)
    } else {
        ((display_label.chars().count() as f64) * 7.2 + 22.0).max(54.0)
    }
}

/// Placement of a localized fit-content chip anchored before its target card, keeping `>= 6px`
/// after the source "+" connector (`x1 + 16.25`) and `>= 6px` before the target card (`x2 - 6`),
/// preferring `8px` before the target. Returns `None` when the localized chip cannot fit without
/// touching a card (in which case Layer 5 reveals it on hover).
fn anchored_chip_placement(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    layout_label_x: f64,
    layout_label_y: f64,
    width: f64,
) -> Option<(f64, f64)> {
    const CONNECTOR_CLEARANCE: f64 = 9.5 + 0.75 + 6.0;
    const PREFERRED_TARGET_GAP: f64 = 8.0;
    const MIN_TARGET_GAP: f64 = 6.0;
    let min_left = x1 + CONNECTOR_CLEARANCE;
    let max_right = x2 - MIN_TARGET_GAP;
    if min_left + width > max_right {
        return None;
    }
    let right = (x2 - PREFERRED_TARGET_GAP).max(min_left + width);
    let center_x = ((right - width / 2.0) * 10.0).round() / 10.0;
    let center_y = if (center_x - layout_label_x).abs() < 0.2 {
        layout_label_y
    } else {
        adjacent_edge_y_at_x(x1, y1, x2, y2, center_x)
    };
    Some((center_x, center_y))
}

fn fit_pill_placement(
    edge: &TopologyEdgeRoute,
    pill_width: f64,
    fit_content: bool,
    dense: bool,
    anchored: bool,
) -> Option<(f64, f64)> {
    if anchored {
        anchored_chip_placement(
            edge.x1,
            edge.y1,
            edge.x2,
            edge.y2,
            edge.label_x,
            edge.label_y,
            pill_width,
        )
    } else if fit_content && dense {
        const CONNECTOR_CLEARANCE: f64 = 9.5 + 0.75 + 6.0;
        if edge.label_x - pill_width / 2.0 < edge.x1 + CONNECTOR_CLEARANCE
            || edge.label_x + pill_width / 2.0 > edge.x2 - 6.0
        {
            anchored_chip_placement(
                edge.x1,
                edge.y1,
                edge.x2,
                edge.y2,
                edge.label_x,
                edge.label_y,
                pill_width,
            )
        } else {
            Some((edge.label_x, edge.label_y))
        }
    } else {
        Some((edge.label_x, edge.label_y))
    }
}

fn topology_fit_aspect(width: f64, height: f64) -> Option<String> {
    if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
        Some(format!("{width} / {height}"))
    } else {
        None
    }
}

fn topology_fit_max_height(height: f64) -> Option<String> {
    if height.is_finite() && height > 0.0 {
        Some(format!("{height}px"))
    } else {
        None
    }
}

fn format_css_px(width: f64) -> Option<String> {
    if width.is_finite() && width > 0.0 {
        Some(format!("{width}px"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_fit_style_helpers_format_positive_finite_dimensions() {
        assert_eq!(
            topology_fit_aspect(1172.0, 542.0).as_deref(),
            Some("1172 / 542")
        );
        assert_eq!(topology_fit_max_height(542.0).as_deref(), Some("542px"));
        assert_eq!(format_css_px(1172.0).as_deref(), Some("1172px"));
        assert_eq!(topology_fit_aspect(0.0, 542.0), None);
        assert_eq!(topology_fit_aspect(1172.0, -10.0), None);
        assert_eq!(topology_fit_aspect(f64::NAN, 542.0), None);
        assert_eq!(topology_fit_max_height(0.0), None);
        assert_eq!(topology_fit_max_height(f64::INFINITY), None);
        assert_eq!(format_css_px(0.0), None);
        assert_eq!(format_css_px(-50.0), None);
        assert_eq!(format_css_px(f64::NAN), None);
    }

    #[test]
    fn short_topology_edge_helper_flags_sub_24px_links() {
        assert!(is_short_topology_edge(100.0, 200.0, 120.0, 200.0)); // 20px adjacent subcol
        assert!(is_short_topology_edge(0.0, 0.0, 23.9, 0.0));
        assert!(!is_short_topology_edge(0.0, 0.0, 24.0, 0.0));
        assert!(!is_short_topology_edge(0.0, 0.0, 132.0, 0.0));
        assert!(!is_short_topology_edge(f64::NAN, 0.0, 10.0, 0.0));
    }

    #[test]
    fn node_card_text_keeps_v1_char_truncation_and_fits_measured_width_when_opted_in() {
        // v1 default (fit_content = false) preserves exact legacy char-count truncation.
        assert_eq!(
            format_node_card_text("1.41.5 · 1 active stream", false, 21, 150.0, 12.0, false),
            "1.41.5 · 1 active st…"
        );
        assert_eq!(
            format_node_card_text("1.31.2 · Indexer proxy", false, 21, 150.0, 12.0, false),
            "1.31.2 · Indexer pro…"
        );
        assert_eq!(
            format_node_card_text("5.0.4 · WireGuard routed", false, 21, 150.0, 12.0, false),
            "5.0.4 · WireGuard ro…"
        );

        // Opt-in fit_content = true uses measured width so narrow-glyph subtitles & gateways fit in full.
        assert_eq!(
            format_node_card_text("Apache2 Web Server", true, 20, 148.0, 13.0, true),
            "Apache2 Web Server"
        );
        assert_eq!(
            format_node_card_text("Apache2 Web Server", true, 20, 138.0, 13.0, true),
            "Apache2 Web Server"
        );
        assert_eq!(
            format_node_card_text("1.41.5 · 1 active stream", true, 20, 148.0, 12.0, false),
            "1.41.5 · 1 active stream"
        );
        assert_eq!(
            format_node_card_text("1.31.2 · Indexer proxy", true, 21, 150.0, 12.0, false),
            "1.31.2 · Indexer proxy"
        );
        assert_eq!(
            format_node_card_text("5.0.4 · WireGuard routed", true, 21, 150.0, 12.0, false),
            "5.0.4 · WireGuard routed"
        );
        assert_eq!(
            format_node_card_text("AetherFlow Runner", true, 18, 148.0, 13.0, true),
            "AetherFlow Runner"
        );

        // B3-r4: the three Dependency labels that truncated at 1920 now fit their fit-content
        // budgets (title: meter at 216px card -> 159.5px; sublabel: full width -> 184px).
        let meter = DependencyMeter::for_card(108.0, true);
        let text_x = -108.0 + 26.0;
        let title_budget = meter.base_x - text_x - 6.0;
        assert_eq!(title_budget, 159.5);
        let subtitle_budget = 108.0 - 6.0 - text_x;
        assert_eq!(subtitle_budget, 184.0);
        for (text, budget, size, bold) in [
            ("Af Transcode Worker", title_budget, 13.0, true),
            ("Privileged socket daemon", subtitle_budget, 12.0, false),
            (
                "Distributed FFmpeg dispatcher",
                subtitle_budget,
                12.0,
                false,
            ),
        ] {
            assert_eq!(
                format_node_card_text(text, true, 18, budget, size, bold),
                text
            );
        }
        // The estimator stays above rendered AF Inter widths (132 / 147 / 174px measured).
        assert!(estimate_inter_text_width("Af Transcode Worker", 13.0, true) > 132.0 * 1.03);
        assert!(estimate_inter_text_width("Privileged socket daemon", 12.0, false) > 147.0 * 1.02);
        assert!(
            estimate_inter_text_width("Distributed FFmpeg dispatcher", 12.0, false) > 174.0 * 1.04
        );
        // v1 meter geometry is unchanged.
        let v1 = DependencyMeter::for_card(114.0, false);
        assert_eq!(
            (v1.base_x, v1.bottom_y, v1.bar_width, v1.step, v1.radius),
            (78.0, 9.0, 3.6, 6.0, 1.4)
        );
        assert_eq!(v1.heights, [5.0, 9.0, 13.0, 17.0]);

        // Genuinely long strings still truncate cleanly to fit inside the card budget.
        let truncated = format_node_card_text(
            "Distributed FFmpeg dispatcher",
            true,
            20,
            148.0,
            12.0,
            false,
        );
        assert!(truncated.ends_with('…'));
        assert!(estimate_inter_text_width(&truncated, 12.0, false) <= 148.0);
    }

    #[test]
    fn fit_content_helpers_keep_v1_class_strings_and_gate_gestures() {
        // v1 (fit_content = false) keeps the exact legacy class strings, including touch-none.
        assert_eq!(
            topology_map_class(true, true, false),
            "af-topology-map af-topology-map-dense is-dragging touch-none"
        );
        assert_eq!(
            topology_map_class(true, false, false),
            "af-topology-map af-topology-map-dense touch-none"
        );
        assert_eq!(
            topology_map_class(false, true, false),
            "af-topology-map is-dragging touch-none"
        );
        assert_eq!(
            topology_map_class(false, false, false),
            "af-topology-map touch-none"
        );
        for dense in [true, false] {
            for dragging in [true, false] {
                let class = topology_map_class(dense, dragging, true);
                assert!(!class.contains("touch-none"));
                assert_eq!(
                    class,
                    topology_map_class(dense, dragging, false).trim_end_matches(" touch-none")
                );
            }
        }

        // Horizontal swipes and Shift+wheel scroll; vertical wheel still zooms.
        assert!(wheel_scrolls_fit_canvas(120.0, 0.0, false));
        assert!(wheel_scrolls_fit_canvas(-40.0, 12.0, false));
        assert!(wheel_scrolls_fit_canvas(0.0, 100.0, true));
        assert!(!wheel_scrolls_fit_canvas(0.0, 100.0, false));
        assert!(!wheel_scrolls_fit_canvas(10.0, -30.0, false));
        assert!(!wheel_scrolls_fit_canvas(0.0, 0.0, false));

        // Scroll cue shows only while content is hidden to the right.
        assert!(canvas_hides_content_right(0.0, 709.0, 950.0));
        assert!(canvas_hides_content_right(239.0, 709.0, 950.0));
        assert!(!canvas_hides_content_right(241.0, 709.0, 950.0));
        assert!(!canvas_hides_content_right(0.0, 952.0, 952.0));

        assert!(is_orthogonal_bus_path(
            "M 10,20 L 30,20 C 34,20 38,24 38,28 L 38,60"
        ));
        assert!(!is_orthogonal_bus_path("M 10,20 C 50,20 60,80 100,80"));
    }

    #[test]
    fn fit_floor_width_matches_the_twelve_pixel_title_floor() {
        assert_eq!(topology_fit_floor_width(1010.0), Some(933.3));
        // The 1280px classic-scrollbar canvas (941.9px) shows the standard compact map whole.
        assert!(topology_fit_floor_width(1010.0).unwrap() <= 941.9);
        // Titles (13px) and sublabels (12px) stay at or above the 12px / 11px floor.
        for (svg_px, floor_px) in [(13.0, 12.0), (12.0, 11.0)] {
            assert!(svg_px * TOPOLOGY_FIT_MIN_SCALE >= floor_px);
        }
        assert_eq!(topology_fit_floor_width(0.0), None);
        assert_eq!(topology_fit_floor_width(f64::NAN), None);
        assert_eq!(topology_fit_min_canvas_width(&[], &[]), None);
        let services: Vec<(String, Value)> = (0..3)
            .map(|i| (format!("svc-{i}"), serde_json::json!({"status": "running"})))
            .collect();
        let width = topology_fit_min_canvas_width(&services, &[]).unwrap();
        assert!(width > 0.0 && width.is_finite());
    }

    #[test]
    fn fit_spacing_is_roomy_where_it_fits_with_hysteresis() {
        let floor = Some(1083.0);
        // Unmeasured canvas: no choice yet (the map renders compact meanwhile).
        assert_eq!(fit_layout_uses_compact(None, floor, None), None);
        // First choice: plain threshold at the roomy floor.
        assert_eq!(
            fit_layout_uses_compact(Some(1580.0), floor, None),
            Some(false)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(1103.9), floor, None),
            Some(false)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(1083.0), floor, None),
            Some(false)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(1082.9), floor, None),
            Some(true)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(941.9), floor, None),
            Some(true)
        );
        // Roomy stays roomy down to the floor; compact needs the hysteresis band to go back,
        // while a 1280 -> 1440 classic-scrollbar resize (1093.9px) cleanly returns to roomy.
        assert_eq!(
            fit_layout_uses_compact(Some(1083.0), floor, Some(false)),
            Some(false)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(1088.0), floor, Some(true)),
            Some(true)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(1090.9), floor, Some(true)),
            Some(true)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(1091.0), floor, Some(true)),
            Some(false)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(1093.9), floor, Some(true)),
            Some(false)
        );
        // A 10px classic scrollbar toggling near the threshold cannot flip it back and forth.
        let mut state = fit_layout_uses_compact(Some(1085.0), floor, None);
        for width in [1075.0, 1085.0, 1075.0, 1085.0] {
            state = fit_layout_uses_compact(Some(width), floor, state);
            assert_eq!(state, Some(true));
        }
        // Without a roomy floor (no services) the previous choice holds.
        assert_eq!(
            fit_layout_uses_compact(Some(900.0), None, Some(false)),
            Some(false)
        );
    }

    #[test]
    fn fit_spacing_floors_for_the_standard_fixture() {
        // The standard dashboard fixture: compact natural width 1010 (floor 933.3), so a 1280
        // window with a classic 10px page scrollbar (canvas 941.9) shows the whole map.
        let names = [
            "aetherflow-api",
            "aetherflow-runner",
            "af-transcode-worker",
            "jellyfin",
            "plex",
            "sonarr",
            "radarr",
            "prowlarr",
            "qbittorrent",
            "grafana",
            "prometheus",
            "bazarr",
            "lidarr",
            "overseerr",
            "tautulli",
            "nextcloud",
        ];
        let services: Vec<(String, Value)> = names
            .iter()
            .map(|id| ((*id).to_string(), serde_json::json!({"status": "running"})))
            .collect();
        let links: Vec<(String, String)> = [
            ("aetherflow-api", "aetherflow-runner"),
            ("aetherflow-api", "af-transcode-worker"),
            ("aetherflow-api", "jellyfin"),
            ("aetherflow-api", "plex"),
            ("jellyfin", "af-transcode-worker"),
            ("sonarr", "prowlarr"),
            ("radarr", "prowlarr"),
            ("sonarr", "qbittorrent"),
            ("radarr", "qbittorrent"),
            ("grafana", "prometheus"),
            ("prometheus", "aetherflow-api"),
        ]
        .iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect();
        assert_eq!(
            topology_fit_min_canvas_width(&services, &links),
            Some(933.3)
        );
        assert!(topology_fit_min_canvas_width(&services, &links).unwrap() <= 951.9 - 17.0);
        let roomy =
            compute_tiered_topology_layout_with(&services, &links, fit_layout_options(false));
        assert_eq!(topology_fit_floor_width(roomy.width), Some(1083.0));
        // 1440 (canvas 1103.9) and 1920 (1580) get the roomy gutters; 1280 gets compact.
        assert_eq!(
            fit_layout_uses_compact(Some(1103.9), Some(1083.0), None),
            Some(false)
        );
        assert_eq!(
            fit_layout_uses_compact(Some(951.9), Some(1083.0), None),
            Some(true)
        );
    }

    #[test]
    fn fit_touch_pans_only_away_from_the_default_view() {
        assert!(fit_view_is_default(1.0, (0.0, 0.0)));
        assert!(!fit_view_is_default(1.2, (0.0, 0.0)));
        assert!(!fit_view_is_default(1.0, (12.0, 0.0)));
        assert!(!fit_view_is_default(1.0, (0.0, -3.0)));
    }

    #[test]
    fn anchored_chips_keep_their_right_edge_and_clear_the_connector() {
        // English chip from the layout: right edge 8px before the target at x2 = 806 in a 90px gutter.
        let layout_w = compact_edge_pill_width("Socket");
        let x1 = 716.0;
        let x2 = 806.0;
        let y1 = 102.0;
        let y2 = 194.0;
        let center_x = ((x2 - 8.0 - layout_w / 2.0) * 10.0).round() / 10.0;
        let center_y = adjacent_edge_y_at_x(x1, y1, x2, y2, center_x);
        // Same width: unchanged.
        assert_eq!(
            anchored_chip_placement(x1, y1, x2, y2, center_x, center_y, layout_w),
            Some((center_x, center_y))
        );
        // Spanish "Enlace": keeps 8px right gap and moves Y onto its own curve.
        let es_w = compact_edge_pill_width("Enlace");
        let (es_x, es_y) =
            anchored_chip_placement(x1, y1, x2, y2, center_x, center_y, es_w).unwrap();
        assert!((es_x + es_w / 2.0 - (x2 - 8.0)).abs() < 0.11);
        assert!(es_x - es_w / 2.0 >= x1 + 16.25 - 1e-9);
        assert!((es_y - adjacent_edge_y_at_x(x1, y1, x2, y2, es_x)).abs() < 0.2);
        // German "Verknüpfung" (~81-86px) cannot fit in a 90px gutter without touching a card,
        // so it drops from static placement (revealed on hover instead).
        assert_eq!(
            anchored_chip_placement(x1, y1, x2, y2, center_x, center_y, 81.0),
            None
        );
        assert_eq!(
            anchored_chip_placement(
                x1,
                y1,
                x2,
                y2,
                center_x,
                center_y,
                compact_edge_pill_width("Verknüpfung"),
            ),
            None
        );
    }

    #[test]
    fn list_status_is_one_dot_and_text_treatment_with_a_singular_exception() {
        let mut node = TopologyCardNode {
            id: "x".into(),
            service_id: "x".into(),
            label: "X".into(),
            subtitle: String::new(),
            details: String::new(),
            status: "running".into(),
            tier: TopologyTier::Service,
            group: ServiceGroup::Active,
            icon: TopologyIconKind::Service,
            x: 0.0,
            y: 0.0,
            width: 216.0,
            height: 64.0,
            incoming_count: 0,
            outgoing_count: 0,
            signal_bars: 0,
            dashed_border: false,
        };
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Overview.runningCount"), "ok")
        );
        node.group = ServiceGroup::Stopped;
        node.status = "stopped".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Overview.stoppedCount"), "muted")
        );
        node.group = ServiceGroup::Exception;
        node.status = "failed".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Failed"), "bad")
        );
        node.status = "stopped".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Failed"), "bad")
        );
        node.status = "running".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Degraded"), "bad")
        );
        node.group = ServiceGroup::Core;
        node.status = "running".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Overview.runningCount"), "ok")
        );
        node.status = "stopped".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Overview.stoppedCount"), "muted")
        );
        node.status = "starting".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Raw("Starting".into()), "muted")
        );
        node.group = ServiceGroup::Other;
        node.status = "starting".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Raw("Starting".into()), "muted")
        );
        node.status = "unknown".into();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Unknown"), "muted")
        );
        node.status = String::new();
        assert_eq!(
            list_row_status(&node),
            (ListStatusLabel::Key("Unknown"), "muted")
        );
    }
}
