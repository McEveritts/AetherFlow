use super::settings::{
    download_text, draft_value, edit, encode, poll_resource_when, text, DraftButtons, DraftCheck,
    DraftInput, DraftSelect, JsonDraft, ResourceFeedback,
};
use crate::state::{
    app, json_rows, owned_resource_reads, run_resource_read, use_api, use_api_when, ApiResource,
    PeerArea, ResourceReads, TabId,
};
use crate::tabs::l10n::{fmt_or_dash, fmt_time, tt, tt_with};
use crate::tabs::l10n::{ConfirmDialog, DataGrid, EmptyState, Modal, Section, TabPanel, TabsBar};
use af_web_core::{api::ApiClient, draft::FormDraft, models::AppIngressConfig};
use af_web_ui::{GridColumn, QrCodeSvg};
use gloo_events::EventListener;
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

mod helpers;
pub(crate) use helpers::valid_domain;
use helpers::*;
mod wireguard;
use wireguard::*;
mod tailscale;
use tailscale::*;
mod outline;
use outline::{classify_outline_status, outline_state_meta, OutlineSettings};
mod tailscale_ingress;
use tailscale_ingress::*;

fn has_leading_overflow(scroll_left: i32) -> bool {
    scroll_left > 1
}

fn has_trailing_overflow(scroll_width: i32, client_width: i32, scroll_left: i32) -> bool {
    client_width > 0
        && scroll_width > client_width + 1
        && scroll_left.saturating_add(client_width) < scroll_width - 1
}

/// Width of the `.af-tabs-scroll` leading fade (1.5rem).
const TAB_FADE_START_PX: f64 = 24.0;

/// Width of the `.af-tabs-scroll` trailing fade (2.5rem).
const TAB_FADE_PX: f64 = 40.0;

/// How far to scroll the tab strip so the selected tab is fully visible and
/// clear of both the leading and trailing fades. Negative scrolls left,
/// positive scrolls right. The browser clamps the result to the scroll range,
/// and at either end of the range that edge's fade is removed.
fn active_tab_scroll_delta(
    list_left: f64,
    list_right: f64,
    item_left: f64,
    item_right: f64,
    leading_fade: f64,
    trailing_fade: f64,
) -> f64 {
    if item_left < list_left + leading_fade {
        item_left - (list_left + leading_fade)
    } else if item_right > list_right - trailing_fade {
        item_right - (list_right - trailing_fade)
    } else {
        0.0
    }
}

fn strip_tab_prefix(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let prefix = trimmed.as_bytes().get(..4)?;
    if prefix.eq_ignore_ascii_case(b"tab:") {
        Some(trimmed[4..].trim())
    } else {
        None
    }
}

fn pending_subtab_uses_default(raw: &str, is_remote: bool) -> bool {
    let Some(tab_id) = strip_tab_prefix(raw) else {
        return false;
    };
    match tab_id.to_ascii_lowercase().as_str() {
        "wireguard" | "tailscale" | "access" | "diagnostics" => false,
        "outline" => is_remote,
        _ => true,
    }
}

fn resolve_pending_subtab(
    raw: &str,
    is_remote: bool,
    wireguard_available: Option<bool>,
    tailscale_available: Option<bool>,
) -> Option<(&'static str, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(tab_id) = strip_tab_prefix(trimmed) {
        return match tab_id.to_ascii_lowercase().as_str() {
            "wireguard" => Some(("wireguard", None)),
            "tailscale" => Some(("tailscale", None)),
            "outline" => {
                if is_remote {
                    Some((
                        default_network_tab(wireguard_available, tailscale_available),
                        None,
                    ))
                } else {
                    Some(("outline", None))
                }
            }
            "access" => Some(("access", None)),
            "diagnostics" => Some(("diagnostics", None)),
            _ => Some((
                default_network_tab(wireguard_available, tailscale_available),
                None,
            )),
        };
    }
    Some(("access", Some(trimmed.to_string())))
}

fn should_poll_outline(
    is_admin: bool,
    is_remote: bool,
    can_read_network: bool,
    last_error_status: Option<u16>,
) -> bool {
    is_admin && !is_remote && can_read_network && last_error_status != Some(404)
}

fn outline_key_count_key(count: u64) -> &'static str {
    if count == 1 {
        "1 access key"
    } else {
        "{n} access keys"
    }
}

fn outline_error_tile_meta(status: u16) -> (&'static str, &'static str) {
    if status == 404 {
        ("Unavailable", "af-tag")
    } else {
        ("Error", "af-status af-status-bad")
    }
}

fn default_network_tab(
    wireguard_available: Option<bool>,
    tailscale_available: Option<bool>,
) -> &'static str {
    if wireguard_available == Some(false) && tailscale_available == Some(true) {
        "tailscale"
    } else {
        "wireguard"
    }
}

fn tailscale_state_meta(state: &str) -> (&'static str, &'static str) {
    match state.trim() {
        "running" => ("Running", "af-status af-status-ok"),
        "needs_login" => ("Needs login", "af-status af-status-warn"),
        "needs_approval" => ("Needs approval", "af-status af-status-warn"),
        "stopped" => ("Stopped", "af-tag"),
        "error" => ("Error", "af-status af-status-bad"),
        "not_installed" => ("Not installed", "af-tag"),
        _ => ("Unknown", "af-tag"),
    }
}

fn tailscale_self_parts(ts: &Value) -> Vec<String> {
    let self_node = &ts["self"];
    if !self_node.is_object() {
        return Vec::new();
    }
    let short_name = {
        let dns = short_dns_label(&text(self_node, "dns_name"));
        if dns.is_empty() {
            text(self_node, "hostname").trim().to_string()
        } else {
            dns
        }
    };
    let first_ip = {
        let single = text(self_node, "tailscale_ip");
        if !single.trim().is_empty() {
            single.trim().to_string()
        } else {
            self_node["tailscale_ips"]
                .as_array()
                .and_then(|ips| ips.iter().find_map(Value::as_str))
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        }
    };
    [short_name, first_ip]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect()
}

fn tailscale_pending_route_count(ts: &Value) -> usize {
    let Some(approved_arr) = ts.get("approved_routes").and_then(Value::as_array) else {
        return 0;
    };
    let Some(advertised_arr) = ts.get("advertised_routes").and_then(Value::as_array) else {
        return 0;
    };
    let approved: Vec<String> = approved_arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut seen = std::collections::HashSet::new();
    advertised_arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|route| !route.is_empty() && seen.insert(route.clone()))
        .filter(|route| !approved.iter().any(|entry| entry == route))
        .count()
}

fn pending_routes_key(count: usize) -> &'static str {
    if count == 1 {
        "1 route awaiting approval"
    } else {
        "{n} routes awaiting approval"
    }
}

fn tailscale_key_expiry_alert(
    self_node: &Value,
    now_ms: f64,
) -> Option<(&'static str, &'static str, Option<u64>)> {
    if !self_node.is_object() {
        return None;
    }
    if self_node["key_expired"].as_bool() == Some(true) {
        return Some(("af-net-tile-sub af-net-tile-bad", "Key expired", None));
    }
    let raw = text(self_node, "key_expiry");
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with("0001-01-01") || !now_ms.is_finite() {
        return None;
    }
    let expiry_ms = af_web_core::charts::parse_utc_timestamp_str_ms(raw)?;
    if !expiry_ms.is_finite() || expiry_ms <= 0.0 {
        return None;
    }
    let remaining_secs = (expiry_ms - now_ms) / 1000.0;
    if remaining_secs <= 0.0 {
        return Some(("af-net-tile-sub af-net-tile-bad", "Key expired", None));
    }
    if remaining_secs >= TAILSCALE_KEY_EXPIRY_WARN_SECS {
        return None;
    }
    let total = remaining_secs.floor() as u64;
    let (label_key, count) = if total < 60 {
        ("Key expires in <1m", None)
    } else if total < 3_600 {
        ("Key expires in {n}m", Some(total / 60))
    } else if total < 86_400 {
        ("Key expires in {n}h", Some(total / 3_600))
    } else {
        ("Key expires in {n}d", Some(total / 86_400))
    };
    Some(("af-net-tile-sub af-net-tile-warn", label_key, count))
}

fn diagnostic_check_meta(check: &Value) -> (&'static str, &'static str) {
    match check.get("ok").and_then(Value::as_bool) {
        Some(true) => return ("af-status af-status-ok", "Passed"),
        Some(false) => return ("af-status af-status-bad", "Failed"),
        None => {}
    }
    for field in ["state", "status", "severity", "level"] {
        if let Some(raw) = check.get(field).and_then(Value::as_str) {
            match raw.trim().to_ascii_lowercase().as_str() {
                "pending" | "awaiting_approval" | "awaiting-approval" => {
                    return ("af-status af-status-warn", "Pending");
                }
                "warn" | "warning" | "degraded" => {
                    return ("af-status af-status-warn", "Warning");
                }
                "ok" | "pass" | "passed" => {
                    return ("af-status af-status-ok", "Passed");
                }
                "fail" | "failed" | "error" => {
                    return ("af-status af-status-bad", "Failed");
                }
                _ => {}
            }
        }
    }
    if check.get("pending").and_then(Value::as_bool) == Some(true) {
        return ("af-status af-status-warn", "Pending");
    }
    if check.get("warn").and_then(Value::as_bool) == Some(true) {
        return ("af-status af-status-warn", "Warning");
    }
    let detail = text(check, "detail").to_ascii_lowercase();
    if detail.contains("awaiting approval") || detail.contains("pending") {
        return ("af-status af-status-warn", "Pending");
    }
    if detail.contains("warning") || detail.contains("unavailable") || detail.contains("expired") {
        return ("af-status af-status-warn", "Warning");
    }
    ("af-tag", "Info")
}

fn render_subline_segments(segments: Vec<(String, bool)>, tabular: bool) -> AnyView {
    let outer_cls = if tabular {
        "af-net-tile-sub tabular-nums"
    } else {
        "af-net-tile-sub"
    };
    view! {
        <p class=outer_cls>
            <span class="af-net-sub-line">
                {segments
                    .into_iter()
                    .map(|(segment, mono)| {
                        let text_cls = mono.then_some("font-mono tabular-nums");
                        view! {
                            <span class="af-net-sub-seg">
                                <span class=text_cls>{segment}</span>
                            </span>
                        }
                    })
                    .collect_view()}
            </span>
        </p>
    }
    .into_any()
}

fn intro_meta_text(context: crate::state::AppContext, v: &Value) -> String {
    let decoded = crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(v);
    let mut parts = Vec::new();
    let os = decoded.platform.trim();
    if !os.is_empty() {
        parts.push(os.to_string());
    }
    match decoded.runner_available {
        Some(true) => parts.push(tt(context, "Runner available")),
        Some(false) => parts.push(tt(context, "Runner unavailable")),
        None if v.is_object() => parts.push(tt(context, "Runner status unknown")),
        None => {}
    }
    let updated = fmt_time(context, &decoded.checked_at);
    if !updated.trim().is_empty() {
        parts.push(tt_with(
            context,
            "Updated {time}",
            &[("time", updated.trim())],
        ));
    }
    if parts.is_empty() {
        fmt_or_dash("")
    } else {
        parts.join(" · ")
    }
}

fn resolve_exit_node_label(ts: &Value, exit_node: &str) -> String {
    let target = exit_node.trim();
    if target.is_empty() {
        return String::new();
    }
    if let Some(peers) = ts["peers"].as_array() {
        if let Some(matched) = peers.iter().find(|peer| {
            text(peer, "tailscale_ip").trim() == target
                || peer["tailscale_ips"].as_array().is_some_and(|ips| {
                    ips.iter()
                        .any(|ip| ip.as_str().map(str::trim) == Some(target))
                })
        }) {
            let host = text(matched, "hostname");
            if !host.trim().is_empty() {
                return host.trim().to_string();
            }
            let dns = short_dns_label(&text(matched, "dns_name"));
            if !dns.is_empty() {
                return dns;
            }
        }
    }
    target.to_string()
}

#[component]
pub fn NetworkTab() -> impl IntoView {
    let context = app();
    view! {
        <Show
            when=move || context.is_admin()
            fallback=move || {
                view! {
                    <EmptyState title="Common.adminRequired" />
                }
            }
        >
            <NetworkAdminContent />
        </Show>
    }
}

#[component]
fn NetworkAdminContent() -> impl IntoView {
    let context = app();
    let can_read_network = Signal::derive(move || context.can_read_area(PeerArea::Network));
    let can_read_outline = Signal::derive(move || {
        context.is_admin() && !context.is_remote() && context.can_read_area(PeerArea::Network)
    });
    let status = use_api_when(can_read_network, "/api/v1/admin/network/status".to_string());
    let configs = use_api_when(
        can_read_network,
        "/api/v1/admin/ingress/configs".to_string(),
    );
    let outline = use_api_when(
        can_read_outline,
        "/api/v1/admin/network/outline/status".to_string(),
    );
    poll_resource_when(status, 10_000, move || {
        context.can_read_area_untracked(PeerArea::Network)
    });
    poll_resource_when(configs, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Network)
    });
    poll_resource_when(outline, 15_000, move || {
        let last_err = outline
            .error
            .with_untracked(|err| err.as_ref().map(|e| e.status));
        should_poll_outline(
            context.is_admin_untracked(),
            context.is_remote_untracked(),
            context.can_read_area_untracked(PeerArea::Network),
            last_err,
        )
    });

    let initial_raw = context.take_pending_subtab(TabId::Network);
    let initial_is_remote = context.is_remote_untracked();
    let initial_target = initial_raw
        .as_deref()
        .and_then(|raw| resolve_pending_subtab(raw, initial_is_remote, None, None));
    let initial_uses_default = initial_raw
        .as_deref()
        .is_some_and(|raw| pending_subtab_uses_default(raw, initial_is_remote));
    let (initial_tab, initial_focus, had_initial_target) = match initial_target {
        Some((tab_id, app_target)) => (tab_id.to_string(), app_target, !initial_uses_default),
        None => ("wireguard".to_string(), None, false),
    };
    let active = RwSignal::new(initial_tab);
    let focused_app = RwSignal::new(initial_focus);
    let initial_tab_settled = RwSignal::new(had_initial_target);

    Effect::new(move |_| {
        context.pending_subtab.track();
        if let Some(raw) = context.take_pending_subtab(TabId::Network) {
            let is_remote = context.is_remote_untracked();
            let (wg_avail, ts_avail, status_ready) = status.data.with_untracked(|v| {
                let decoded =
                    crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(v);
                (
                    decoded.wireguard_available,
                    decoded.tailscale_available,
                    v.is_object(),
                )
            });
            if let Some((tab_id, app_target)) =
                resolve_pending_subtab(&raw, is_remote, wg_avail, ts_avail)
            {
                let needs_default_settle =
                    pending_subtab_uses_default(&raw, is_remote) && !status_ready;
                initial_tab_settled.set(!needs_default_settle);
                active.set(tab_id.to_string());
                focused_app.set(app_target);
            }
        }
    });

    let last_remote_server_epoch = StoredValue::new(context.server_epoch.get_untracked());
    Effect::new(move |_| {
        let is_remote = context.is_remote();
        let server_epoch = context.server_epoch.get();
        let server_changed = last_remote_server_epoch.get_value() != server_epoch;
        last_remote_server_epoch.set_value(server_epoch);
        if is_remote && active.get_untracked() == "outline" {
            if server_changed {
                active.set("wireguard".to_string());
                initial_tab_settled.set(false);
            } else {
                let (preferred, status_ready) = status.data.with_untracked(|v| {
                    let decoded =
                        crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(v);
                    (
                        default_network_tab(
                            decoded.wireguard_available,
                            decoded.tailscale_available,
                        ),
                        v.is_object(),
                    )
                });
                active.set(preferred.to_string());
                if !status_ready {
                    initial_tab_settled.set(false);
                }
            }
        }
    });

    Effect::new(move |_| {
        let ready = status.data.with(Value::is_object);
        if !ready || initial_tab_settled.get_untracked() {
            return;
        }
        initial_tab_settled.set(true);
        if active.get_untracked() != "wireguard" {
            return;
        }
        let decoded = status
            .data
            .with(crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>);
        let preferred =
            default_network_tab(decoded.wireguard_available, decoded.tailscale_available);
        if preferred != "wireguard" {
            active.set(preferred.to_string());
        }
    });

    let tabs_wrap = NodeRef::<leptos::html::Div>::new();
    let tabs_overflow = RwSignal::new(false);
    let tabs_overflow_start = RwSignal::new(false);
    let tab_listeners = StoredValue::new_local(Vec::<EventListener>::new());
    let tab_settle = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    let tab_observer = StoredValue::new_local(
        None::<(web_sys::ResizeObserver, Closure<dyn FnMut(js_sys::Array)>)>,
    );
    let sync_tabs_overflow = move || {
        let (overflows_start, overflows_end) = tabs_wrap
            .try_get_untracked()
            .flatten()
            .and_then(|wrap| wrap.query_selector("[role='tablist']").ok().flatten())
            .map(|el| {
                (
                    has_leading_overflow(el.scroll_left()),
                    has_trailing_overflow(el.scroll_width(), el.client_width(), el.scroll_left()),
                )
            })
            .unwrap_or((false, false));
        if tabs_overflow_start
            .try_get_untracked()
            .is_some_and(|cur| cur != overflows_start)
        {
            let _ = tabs_overflow_start.try_set(overflows_start);
        }
        if tabs_overflow
            .try_get_untracked()
            .is_some_and(|cur| cur != overflows_end)
        {
            let _ = tabs_overflow.try_set(overflows_end);
        }
    };
    Effect::new(move |_| {
        context.locale.track();
        context.sidebar_pinned.track();
        let _ = context.is_remote();
        let Some(wrap) = tabs_wrap.get() else {
            return;
        };
        sync_tabs_overflow();
        tab_settle.set_value(Some(gloo_timers::callback::Timeout::new(0, move || {
            sync_tabs_overflow();
        })));
        tab_observer.update_value(|existing| {
            if let Some((observer, _)) = existing.take() {
                observer.disconnect();
            }
        });
        let mut listeners = Vec::new();
        if let Ok(Some(tablist)) = wrap.query_selector("[role='tablist']") {
            let callback =
                Closure::<dyn FnMut(js_sys::Array)>::new(move |_entries: js_sys::Array| {
                    sync_tabs_overflow();
                });
            if let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) {
                observer.observe(&tablist);
                observer.observe(&wrap);
                tab_observer.set_value(Some((observer, callback)));
            }
            let target: web_sys::EventTarget = tablist.unchecked_into();
            listeners.push(EventListener::new(&target, "scroll", move |_| {
                sync_tabs_overflow();
            }));
        }
        if let Some(window) = web_sys::window() {
            listeners.push(EventListener::new(&window, "resize", move |_| {
                sync_tabs_overflow();
            }));
        }
        tab_listeners.set_value(listeners);
    });
    // Keep the selected tab clear of the leading and trailing overflow fades (phone widths).
    // Only the tab strip scrolls, so the page and Tab order are untouched.
    Effect::new(move |_| {
        let _ = active.get();
        let Some(window) = web_sys::window() else {
            return;
        };
        // The frame callback can run after the page unmounts (for example in a
        // background browser tab), so read the reactive handles with `try_*`
        // and stop if they have been disposed.
        let callback = Closure::once_into_js(move || {
            let Some(list) = tabs_wrap
                .try_get_untracked()
                .flatten()
                .and_then(|wrap| wrap.query_selector("[role='tablist']").ok().flatten())
            else {
                return;
            };
            if tabs_overflow.try_get_untracked().is_none()
                || tabs_overflow_start.try_get_untracked().is_none()
            {
                return;
            }
            let Some(tab) = list
                .query_selector("[role='tab'][aria-selected='true']")
                .ok()
                .flatten()
            else {
                return;
            };
            let bounds = list.get_bounding_client_rect();
            let item = tab.get_bounding_client_rect();
            let delta = active_tab_scroll_delta(
                bounds.left(),
                bounds.right(),
                item.left(),
                item.right(),
                TAB_FADE_START_PX,
                TAB_FADE_PX,
            );
            if delta != 0.0 {
                let next_scroll = (list.scroll_left() + delta.round() as i32).max(0);
                if next_scroll != list.scroll_left() {
                    list.set_scroll_left(next_scroll);
                }
            }
            sync_tabs_overflow();
        });
        let _ = window.request_animation_frame(callback.unchecked_ref());
    });
    on_cleanup(move || {
        tab_listeners.set_value(Vec::new());
        tab_settle.set_value(None);
        tab_observer.update_value(|existing| {
            if let Some((observer, _)) = existing.take() {
                observer.disconnect();
            }
        });
    });

    let runner_unavailable = Memo::new(move |_| {
        status.data.with(|v| {
            crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(v)
                .runner_available
                == Some(false)
        })
    });
    let vpn_summary_ready = Memo::new(move |_| {
        can_read_network.get() && !runner_unavailable.get() && status.data.with(Value::is_object)
    });

    view! {
        <section class="af-page af-network">
            <Show
                when=move || context.is_admin()
                fallback=move || {
                    view! {
                        <EmptyState title="Common.adminRequired" />
                    }
                }
            >
                <header class="af-page-intro af-page-intro-plain">
                    <div class="min-w-0">
                        <h2 class="af-page-title">
                            {move || tt(context, "Tabs.networkHeading")}
                        </h2>
                        <p
                            class="af-page-lede"
                            title=move || status.data.with(|v| text(v, "checked_at"))
                        >
                            {move || status.data.with(|v| intro_meta_text(context, v))}
                        </p>
                    </div>
                    <div class="af-actions">
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || status.loading.get() || !can_read_network.get()
                            title=move || context.area_block_reason(PeerArea::Network, false).unwrap_or_default()
                            on:click=move |_| {
                                if context.can_read_area_untracked(PeerArea::Network) {
                                    status.refresh();
                                    configs.refresh();
                                    if context.is_admin_untracked() && !context.is_remote_untracked()
                                    {
                                        outline.refresh();
                                    }
                                }
                            }
                            aria-label=move || tt(context, "Refresh network")
                        >
                            {move || tt(context, "Common.refresh")}
                        </button>
                    </div>
                </header>
                <Show when=move || can_read_network.get() && !context.can_write_area(PeerArea::Network)>
                    <p role="note" class="af-notice af-notice-info text-sm">
                        {move || context.area_block_reason(PeerArea::Network, true).unwrap_or_default()}
                    </p>
                </Show>
                <ResourceFeedback resource=status />
                <Show when=move || can_read_network.get() && runner_unavailable.get()>
                    <p role="status" class="af-notice af-notice-warn text-sm">
                        {move || {
                            status.data.with(|v| {
                                let message = runner_unavailable_message(v);
                                if message.is_empty() {
                                    tt(context, "Privileged VPN runner is unavailable.")
                                } else {
                                    message
                                }
                            })
                        }}
                    </p>
                </Show>
                <section
                    role="region"
                    aria-label=move || tt(context, "Network summary")
                    class=move || {
                        if context.is_remote() {
                            "af-hairline-grid af-net-summary-grid af-net-summary-grid-remote"
                        } else {
                            "af-hairline-grid af-net-summary-grid"
                        }
                    }
                >
                    <div class="af-tile af-net-summary-tile" data-testid="net-summary-wireguard">
                        <p class="af-caps">{move || tt(context, "WireGuard")}</p>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return view! {
                                    <p class="af-net-tile-value">{fmt_or_dash("")}</p>
                                }
                                .into_any();
                            }
                            let (label, tone_cls, segments) = status.data.with(|v| {
                                let wg = crate::tabs::contracts::decode::<
                                    crate::tabs::contracts::WireGuardStatus,
                                >(&v["wireguard"]);
                                let (label, tone_cls) = wireguard_state_meta(&wg.state);
                                let mut parts = Vec::new();
                                if !wg.interface.trim().is_empty() {
                                    parts.push((wg.interface.trim().to_string(), true));
                                }
                                let port = wg.listen_port.trim();
                                if !port.is_empty() && port != "0" {
                                    parts.push((
                                        tt_with(context, "{port}/UDP", &[("port", port)]),
                                        true,
                                    ));
                                }
                                (label, tone_cls, parts)
                            });
                            view! {
                                <p class="af-net-tile-value">
                                    <span class=tone_cls>{tt(context, label)}</span>
                                </p>
                                {(!segments.is_empty()).then(|| render_subline_segments(segments, false))}
                            }
                            .into_any()
                        }}
                    </div>
                    <div class="af-tile af-net-summary-tile" data-testid="net-summary-wg-peers">
                        <p class="af-caps">{move || tt(context, "WG peers")}</p>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return view! {
                                    <p class="af-net-tile-value">{fmt_or_dash("")}</p>
                                }
                                .into_any();
                            }
                            let (value_text, sub_text) = status.data.with(|v| {
                                let now = now_ms();
                                let peers = v["wireguard"]["peers"]
                                    .as_array()
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]);
                                let total = peers.len();
                                let connected = peers
                                    .iter()
                                    .filter(|p| wg_link_state(p, now) == LinkState::Connected)
                                    .count();
                                let never = peers
                                    .iter()
                                    .filter(|p| wg_link_state(p, now) == LinkState::Never)
                                    .count();
                                let value = tt_with(
                                    context,
                                    "{connected} / {total} connected",
                                    &[
                                        ("connected", &connected.to_string()),
                                        ("total", &total.to_string()),
                                    ],
                                );
                                let sub = if total == 0 {
                                    fmt_or_dash("")
                                } else if never > 0 {
                                    tt_with(
                                        context,
                                        "{n} never connected",
                                        &[("n", &never.to_string())],
                                    )
                                } else {
                                    let latest = peers
                                        .iter()
                                        .filter_map(|p| age_secs(&p["latest_handshake"], now))
                                        .reduce(f64::min);
                                    match latest {
                                        Some(age) => tt_with(
                                            context,
                                            "Last handshake {age}",
                                            &[("age", &relative_age(context, age))],
                                        ),
                                        None => fmt_or_dash(""),
                                    }
                                };
                                (value, sub)
                            });
                            view! {
                                <p class="af-net-tile-value tabular-nums">{value_text}</p>
                                <p class="af-net-tile-sub tabular-nums">{sub_text}</p>
                            }
                            .into_any()
                        }}
                    </div>
                    <div class="af-tile af-net-summary-tile" data-testid="net-summary-tailscale">
                        <p class="af-caps">{move || tt(context, "Tailscale")}</p>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return view! {
                                    <p class="af-net-tile-value">{fmt_or_dash("")}</p>
                                }
                                .into_any();
                            }
                            let (label, tone_cls, segments, expiry_alert) = status.data.with(|v| {
                                let ts_val = &v["tailscale"];
                                let ts = crate::tabs::contracts::decode::<
                                    crate::tabs::contracts::TailscaleStatus,
                                >(ts_val);
                                let (label, tone_cls) = tailscale_state_meta(&ts.state);
                                let segments: Vec<(String, bool)> = tailscale_self_parts(ts_val)
                                    .into_iter()
                                    .map(|part| (part, true))
                                    .collect();
                                let alert = tailscale_key_expiry_alert(&ts_val["self"], now_ms())
                                    .map(|(cls, key, count)| {
                                        let text = match count {
                                            Some(n) => tt_with(context, key, &[("n", &n.to_string())]),
                                            None => tt(context, key),
                                        };
                                        (cls, text)
                                    });
                                (label, tone_cls, segments, alert)
                            });
                            view! {
                                <p class="af-net-tile-value">
                                    <span class=tone_cls>{tt(context, label)}</span>
                                </p>
                                {(!segments.is_empty()).then(|| render_subline_segments(segments, false))}
                                {expiry_alert.map(|(cls, text)| view! {
                                    <p class=cls>{text}</p>
                                })}
                            }
                            .into_any()
                        }}
                    </div>
                    <div class="af-tile af-net-summary-tile" data-testid="net-summary-tailnet">
                        <p class="af-caps">{move || tt(context, "Tailnet")}</p>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return view! {
                                    <p class="af-net-tile-value">{fmt_or_dash("")}</p>
                                }
                                .into_any();
                            }
                            let (value_text, segments, pending_alert) = status.data.with(|v| {
                                let ts_val = &v["tailscale"];
                                let ts = crate::tabs::contracts::decode::<
                                    crate::tabs::contracts::TailscaleStatus,
                                >(ts_val);
                                let peers = ts_val["peers"]
                                    .as_array()
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]);
                                let total = peers.len();
                                let online = peers
                                    .iter()
                                    .filter(|p| p["online"].as_bool() == Some(true))
                                    .count();
                                let value = tt_with(
                                    context,
                                    "{online} / {total} online",
                                    &[
                                        ("online", &online.to_string()),
                                        ("total", &total.to_string()),
                                    ],
                                );
                                let routing = if !ts.exit_node.trim().is_empty() {
                                    let target = resolve_exit_node_label(ts_val, &ts.exit_node);
                                    tt_with(context, "Exit node: {target}", &[("target", &target)])
                                } else {
                                    tt(context, "Direct routing")
                                };
                                let mut parts = vec![(routing, false)];
                                if ts.advertise_exit_node {
                                    parts.push((tt(context, "Offers exit node"), false));
                                }
                                let pending = tailscale_pending_route_count(ts_val);
                                let pending_alert = (pending > 0).then(|| {
                                    let key = pending_routes_key(pending);
                                    if pending == 1 {
                                        tt(context, key)
                                    } else {
                                        tt_with(context, key, &[("n", &pending.to_string())])
                                    }
                                });
                                (value, parts, pending_alert)
                            });
                            view! {
                                <p class="af-net-tile-value tabular-nums">{value_text}</p>
                                {render_subline_segments(segments, false)}
                                {pending_alert.map(|text| view! {
                                    <p class="af-net-tile-sub af-net-tile-warn">{text}</p>
                                })}
                            }
                            .into_any()
                        }}
                    </div>
                    <Show when=move || !context.is_remote()>
                        <div class="af-tile af-net-summary-tile" data-testid="net-summary-outline">
                            <p class="af-caps">{move || tt(context, "Outline")}</p>
                            {move || {
                                if !can_read_outline.get() || runner_unavailable.get() {
                                    return view! {
                                        <p class="af-net-tile-value">{fmt_or_dash("")}</p>
                                    }
                                    .into_any();
                                }
                                if let Some(error_status) = outline
                                    .error
                                    .with(|err| err.as_ref().map(|e| e.status))
                                {
                                    let (label, tone_cls) = outline_error_tile_meta(error_status);
                                    return view! {
                                        <p class="af-net-tile-value">
                                            <span class=tone_cls>{tt(context, label)}</span>
                                        </p>
                                    }
                                    .into_any();
                                }
                                if outline.data.with(Value::is_null) {
                                    return view! {
                                        <p class="af-net-tile-value">{fmt_or_dash("")}</p>
                                    }
                                    .into_any();
                                }
                                let (label, tone_cls, segments) = outline.data.with(|v| {
                                    let state = classify_outline_status(v);
                                    let (label, tone_cls) = outline_state_meta(state);
                                    let mut parts = Vec::new();
                                    if let Some(count) = v["key_count"].as_u64() {
                                        let key = outline_key_count_key(count);
                                        parts.push((
                                            if count == 1 {
                                                tt(context, key)
                                            } else {
                                                tt_with(context, key, &[("n", &count.to_string())])
                                            },
                                            false,
                                        ));
                                    }
                                    if let Some(bytes) = v["transfer_30d_bytes"].as_u64() {
                                        parts.push((
                                            tt_with(
                                                context,
                                                "{bytes} in 30 days",
                                                &[(
                                                    "bytes",
                                                    &fmt_decimal_bytes(context, bytes as f64),
                                                )],
                                            ),
                                            false,
                                        ));
                                    }
                                    (label, tone_cls, parts)
                                });
                                view! {
                                    <p class="af-net-tile-value">
                                        <span class=tone_cls>{tt(context, label)}</span>
                                    </p>
                                    {(!segments.is_empty()).then(|| render_subline_segments(segments, true))}
                                }
                                .into_any()
                            }}
                        </div>
                    </Show>
                    <div class="af-tile af-net-summary-tile" data-testid="net-summary-access">
                        <p class="af-caps">{move || tt(context, "External access")}</p>
                        {move || {
                            if !can_read_network.get() || configs.data.with(Value::is_null) {
                                return view! {
                                    <p class="af-net-tile-value">{fmt_or_dash("")}</p>
                                }
                                .into_any();
                            }
                            let (value_text, sub_text) = configs.data.with(|v| {
                                let rows = ingress_rows(v);
                                let total = rows.len();
                                let public = rows
                                    .iter()
                                    .filter(|r| r["externalAccessEnabled"].as_bool() == Some(true))
                                    .count();
                                let tls = rows
                                    .iter()
                                    .filter(|r| r["tlsEnabled"].as_bool() == Some(true))
                                    .count();
                                (
                                    tt_with(
                                        context,
                                        "{public} public",
                                        &[("public", &public.to_string())],
                                    ),
                                    tt_with(
                                        context,
                                        "{tls} TLS · {total} apps",
                                        &[
                                            ("tls", &tls.to_string()),
                                            ("total", &total.to_string()),
                                        ],
                                    ),
                                )
                            });
                            view! {
                                <p class="af-net-tile-value tabular-nums">{value_text}</p>
                                <p class="af-net-tile-sub tabular-nums">{sub_text}</p>
                            }
                            .into_any()
                        }}
                    </div>
                </section>
                <div
                    class="af-tabs-scroll"
                    node_ref=tabs_wrap
                    data-overflow=move || if tabs_overflow.get() { "true" } else { "false" }
                    data-overflow-start=move || if tabs_overflow_start.get() { "true" } else { "false" }
                >
                    <TabsBar
                        id_prefix="network"
                        active
                        tabs=Signal::derive(move || {
                            let mut tabs = vec![
                                ("wireguard".into(), tt(context, "WireGuard")),
                                ("tailscale".into(), tt(context, "Tailscale")),
                            ];
                            if !context.is_remote() {
                                tabs.push(("outline".into(), tt(context, "Outline")));
                            }
                            tabs.push(("access".into(), tt(context, "External access")));
                            tabs.push(("diagnostics".into(), tt(context, "Diagnostics")));
                            tabs
                        })
                    />
                </div>
                <TabPanel id_prefix="network" id=Signal::derive(move || active.get())>
                    <Show when=move || active.get() == "wireguard">
                        <div class="min-w-0 max-w-full">
                            <WireGuardSettings status />
                        </div>
                    </Show>
                    <Show when=move || active.get() == "tailscale">
                        <div class="min-w-0 max-w-full">
                            <TailscaleSettings status />
                        </div>
                    </Show>
                    <Show when=move || !context.is_remote() && active.get() == "outline">
                        <div class="min-w-0 max-w-full">
                            <OutlineSettings status=outline runner_unavailable />
                        </div>
                    </Show>
                    <Show when=move || active.get() == "access">
                        <div class="min-w-0 max-w-full">
                            <ExternalAccessSettings configs focused_app />
                        </div>
                    </Show>
                    <Show when=move || active.get() == "diagnostics">
                        <div class="min-w-0 max-w-full">
                            <NetworkDiagnostics status />
                        </div>
                    </Show>
                </TabPanel>
            </Show>
        </section>
    }
}
fn diagnostics_allowed(runner_available: Option<bool>, requested: u64) -> bool {
    runner_available == Some(true) || requested > 0
}

fn diagnostics_empty_checks_key(runner_available: Option<bool>) -> &'static str {
    if runner_available == Some(true) {
        "No diagnostic checks reported"
    } else {
        "No diagnostic checks reported. Choose Run diagnostics to request a check."
    }
}
#[component]
fn NetworkDiagnostics(status: ApiResource) -> impl IntoView {
    let context = app();
    let hardware = use_api("/api/v1/auth/system/hardware".to_string());
    let provider = RwSignal::new("wireguard".to_string());
    let diagnostics = ApiResource {
        data: RwSignal::new(Value::Null),
        loading: RwSignal::new(false),
        error: RwSignal::new(None),
        revision: RwSignal::new(0),
    };
    let generation = RwSignal::new(0u64);
    let reads = owned_resource_reads();
    let last_epochs = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
    ));
    Effect::new(move |_| {
        let auth = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        if last_epochs.get_value() != (auth, server_epoch) {
            last_epochs.set_value((auth, server_epoch));
            reads.with_value(ResourceReads::cancel);
            diagnostics.data.set(Value::Null);
            diagnostics.error.set(None);
            diagnostics.loading.set(false);
            if diagnostics.revision.get_untracked() != 0 {
                diagnostics.revision.set(0);
                return;
            }
        }
        let can_read_network = context.can_read_area(crate::state::PeerArea::Network);
        let available = crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(
            &status.data.get(),
        )
        .runner_available;
        let requested = diagnostics.revision.get();
        let provider = provider.get();
        generation.update(|ticket| *ticket += 1);
        let ticket = generation.get_untracked();
        if !can_read_network || !diagnostics_allowed(available, requested) {
            reads.with_value(ResourceReads::cancel);
            diagnostics.loading.set(false);
            diagnostics.error.set(None);
            if !can_read_network {
                diagnostics.data.set(Value::Null);
            }
            return;
        }
        diagnostics.loading.set(true);
        let Some(job) = reads.try_update_value(ResourceReads::next) else {
            return;
        };
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(diagnostics.loading, generation, ticket);
        spawn_local(async move {
            let path = format!("/api/v1/admin/network/diagnostics?provider={provider}");
            let Some(result) = run_resource_read(job, ApiClient.get(&path)).await else {
                return;
            };
            if generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
            {
                return;
            }
            match result {
                Ok(data) => {
                    diagnostics.data.set(data);
                    diagnostics.error.set(None);
                }
                Err(error)
                    if matches!(
                        error.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) =>
                {
                    return;
                }
                Err(error) => diagnostics.error.set(Some(error)),
            }
            busy_guard.release();
        });
    });
    let interfaces = Signal::derive(move || {
        serde_json::to_value(crate::tabs::contracts::hardware(&hardware.data.get()).network)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    });
    let checks = Signal::derive(move || {
        diagnostics
            .data
            .with(|v| v["checks"].as_array().cloned().unwrap_or_default())
    });
    view! {
        <Section title="Diagnostics">
            <div class="af-net-diag-toolbar mb-5">
                <div class="af-net-diag-provider">
                    <span class="af-caps">{move || tt(context, "Provider")}</span>
                    <div
                        role="group"
                        aria-label=move || tt(context, "VPN diagnostic provider")
                        class="af-segmented"
                    >
                        <button
                            type="button"
                            class="af-tab"
                            aria-pressed=move || (provider.get() == "wireguard").to_string()
                            on:click=move |_| provider.set("wireguard".to_string())
                        >
                            {move || tt(context, "WireGuard")}
                        </button>
                        <button
                            type="button"
                            class="af-tab"
                            aria-pressed=move || (provider.get() == "tailscale").to_string()
                            on:click=move |_| provider.set("tailscale".to_string())
                        >
                            {move || tt(context, "Tailscale")}
                        </button>
                    </div>
                </div>
                <div class="af-actions af-actions-end">
                    <button
                        type="button"
                        class="af-btn"
                        data-tone="accent"
                        disabled=move || diagnostics.loading.get() || !context.can_read_area(PeerArea::Network)
                        title=move || context.area_block_reason(PeerArea::Network, false).unwrap_or_default()
                        on:click=move |_| {
                            if !context.can_read_area_untracked(PeerArea::Network) {
                                return;
                            }
                            diagnostics.refresh();
                            hardware.refresh();
                        }
                    >
                        {move || tt(context, "Run diagnostics")}
                    </button>
                </div>
            </div>
            <ResourceFeedback resource=hardware />
            <ResourceFeedback resource=diagnostics />
            <div class="space-y-6">
                <div>
                    <h3 class="af-caps mb-2">
                        {move || tt(context, "Firewall and connectivity checks")}
                    </h3>
                    {move || {
                        let list = checks.get();
                        if list.is_empty() {
                            let runner_available = status.data.with(|v| {
                                crate::tabs::contracts::decode::<
                                    crate::tabs::contracts::NetworkStatus,
                                >(v)
                                .runner_available
                            });
                            return view! {
                                <p class="text-sm text-slate-400">
                                    {tt(context, diagnostics_empty_checks_key(runner_available))}
                                </p>
                            }
                            .into_any();
                        }
                        view! {
                            <div class="af-net-checks">
                                {list
                                    .into_iter()
                                    .map(|check| {
                                        let (tone_cls, status_key) = diagnostic_check_meta(&check);
                                        let status_label = tt(context, status_key);
                                        let name = fmt_or_dash(&text(&check, "name"));
                                        let detail = text(&check, "detail");
                                        let detail_display = if detail.trim().is_empty() {
                                            String::new()
                                        } else {
                                            fmt_time(context, detail.trim())
                                        };
                                        view! {
                                            <div class="af-row af-net-check-row">
                                                <span class=format!("{tone_cls} af-net-check-status")>
                                                    {status_label}
                                                </span>
                                                <div class="min-w-0 flex-1">
                                                    <p class="af-item-title">{name}</p>
                                                    {(!detail_display.is_empty()).then(|| view! {
                                                        <p class="text-xs text-slate-400 break-words mt-0.5">
                                                            {detail_display}
                                                        </p>
                                                    })}
                                                </div>
                                            </div>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                        }
                        .into_any()
                    }}
                </div>
                <div>
                    <h3 class="af-caps mb-2">
                        {move || tt(context, "Host network adapters")}
                    </h3>
                    <DataGrid
                        label="Host network adapters"
                        rows=interfaces
                        columns=vec![
                            GridColumn::new("name", "Interface"),
                            GridColumn::new("mac", "MAC"),
                            GridColumn::new("vendor", "Vendor").medium(),
                            GridColumn::new("product", "Adapter").wide(),
                        ]
                    />
                </div>
            </div>
            <Show when=move || diagnostics.data.with(|v| !text(v, "logs").trim().is_empty())>
                <details class="mt-5">
                    <summary class="af-disclosure">
                        {move || tt(context, "Daemon log")}
                    </summary>
                    <pre class="af-code p-3 text-xs whitespace-pre-wrap break-all max-h-72 overflow-auto mt-2">
                        {move || diagnostics.data.with(|v| text(v, "logs"))}
                    </pre>
                </details>
            </Show>
            <p class="text-xs text-slate-400 mt-4">
                {move || {
                    status.data.with(|v| {
                        let port = text(&v["wireguard"], "listen_port");
                        let port = port.trim();
                        if !port.is_empty() && port != "0" {
                            tt_with(
                                context,
                                "WireGuard UDP {port} · Observed hardware, VPN connectivity, and forwarding checks only.",
                                &[("port", port)],
                            )
                        } else {
                            tt(
                                context,
                                "Observed hardware, VPN connectivity, and forwarding checks only.",
                            )
                        }
                    })
                }}
            </p>
        </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_remain_lazy_without_a_runner_or_an_explicit_request() {
        assert!(!diagnostics_allowed(None, 0));
        assert!(!diagnostics_allowed(Some(false), 0));
        assert!(diagnostics_allowed(Some(true), 0));
        assert!(diagnostics_allowed(Some(false), 1));
        assert!(diagnostics_allowed(None, 1));
    }
    #[test]
    fn unconfigured_wireguard_has_readable_placeholders() {
        for value in [
            Value::Null,
            json!({"listen_port":"","addresses":[],"public_key":""}),
            json!({"listen_port":0,"address":[],"public_key":" "}),
        ] {
            assert_eq!(wireguard_listen(&value), "Not configured");
            assert_eq!(wireguard_addresses(&value), "None assigned");
            assert_eq!(wireguard_public_key(&value), "Not generated");
        }
        let configured = json!({"listen_port":51820,"addresses":["10.0.0.1/24","fd00::1/64"],"public_key":"server-key"});
        assert_eq!(wireguard_listen(&configured), "51820 / UDP");
        assert_eq!(wireguard_addresses(&configured), "10.0.0.1/24, fd00::1/64");
        assert_eq!(
            wireguard_addresses(&json!({"address":"10.1.0.1/24"})),
            "10.1.0.1/24"
        );
        assert_eq!(wireguard_public_key(&configured), "server-key");
    }

    #[test]
    fn tailscale_login_links_and_ingress_domains_are_validated() {
        assert!(safe_login_url("https://login.tailscale.com/a/abcdef"));
        for input in [
            "http://login.tailscale.com/a/abc",
            "https://login.tailscale.com.evil.test/a/abc",
            "https://user@login.tailscale.com/a/abc",
            "https://login.tailscale.com:8443/a/abc",
            "https://login.tailscale.com/a/",
        ] {
            assert!(!safe_login_url(input), "{input}");
        }
        assert!(valid_domain("media.example.com"));
        assert!(!valid_domain("-media.example.com"));
        assert!(!valid_domain("media..example.com"));
    }

    #[test]
    fn peer_export_requires_server_identity_and_explicit_split_routes() {
        let peer = json!({"allowed_ips":"10.0.0.2/32"});
        let server = json!({"wireguard":{"public_key":"server-key"}});
        let sent = json!({"tunnel":"full_ipv4","client_endpoint":"vpn.example.com:51820","dns":"1.1.1.1","keepalive":"25"});
        let config = client_config(&sent, &peer, "client-private", &server).unwrap();
        assert!(config.contains("Address = 10.0.0.2/32"));
        assert!(config.contains("AllowedIPs = 0.0.0.0/0"));
        assert!(!config.contains("::/0"));
        assert!(client_config(&sent, &peer, "", &server).is_err());
        assert!(client_config(&sent, &peer, "client-private", &json!({})).is_err());
        let split = json!({"tunnel":"split","split":"","client_endpoint":"vpn.example.com:51820"});
        assert!(client_config(&split, &peer, "client-private", &server).is_err());
    }

    #[test]
    fn pending_subtab_routes_tab_prefix_and_treats_bare_ids_as_focused_apps() {
        assert_eq!(resolve_pending_subtab("", false, None, None), None);
        assert_eq!(resolve_pending_subtab("   ", false, None, None), None);
        assert_eq!(
            resolve_pending_subtab("tab:wireguard", false, None, None),
            Some(("wireguard", None))
        );
        assert_eq!(
            resolve_pending_subtab("tab:tailscale", false, None, None),
            Some(("tailscale", None))
        );
        assert_eq!(
            resolve_pending_subtab("tab:outline", false, None, None),
            Some(("outline", None))
        );
        assert_eq!(
            resolve_pending_subtab("  tab:outline  ", false, Some(false), Some(true)),
            Some(("outline", None))
        );
        // Remote context falls back to the C1 default and never treats "tab:outline" as a focused app.
        assert_eq!(
            resolve_pending_subtab("tab:outline", true, None, None),
            Some(("wireguard", None))
        );
        assert_eq!(
            resolve_pending_subtab("tab:outline", true, Some(true), Some(true)),
            Some(("wireguard", None))
        );
        assert_eq!(
            resolve_pending_subtab("tab:outline", true, Some(false), Some(true)),
            Some(("tailscale", None))
        );
        assert_eq!(
            resolve_pending_subtab("  tab:outline  ", true, Some(false), Some(true)),
            Some(("tailscale", None))
        );
        assert_eq!(
            resolve_pending_subtab("tab:access", false, None, None),
            Some(("access", None))
        );
        assert_eq!(
            resolve_pending_subtab("tab:diagnostics", false, None, None),
            Some(("diagnostics", None))
        );
        // R3-B2-1: case-insensitive trimmed `tab:` prefix and id matching.
        assert_eq!(
            resolve_pending_subtab("TAB:Outline", false, None, None),
            Some(("outline", None))
        );
        assert_eq!(
            resolve_pending_subtab("  Tab:WireGuard  ", false, None, None),
            Some(("wireguard", None))
        );
        assert_eq!(
            resolve_pending_subtab("tab:  ACCESS  ", false, None, None),
            Some(("access", None))
        );
        assert_eq!(
            resolve_pending_subtab("tAb:Diagnostics", false, None, None),
            Some(("diagnostics", None))
        );
        assert_eq!(
            resolve_pending_subtab("TAB:Outline", true, Some(false), Some(true)),
            Some(("tailscale", None))
        );
        // R3-B2-1: unknown `tab:<x>` selects the C1 default tab and never focuses an app.
        for unknown in [
            "tab:foo",
            "TAB:unknown",
            "tab:",
            "tab:   ",
            "  TAB:future  ",
        ] {
            assert_eq!(
                resolve_pending_subtab(unknown, false, None, None),
                Some(("wireguard", None)),
                "unknown {unknown} should fall back to default tab"
            );
            assert_eq!(
                resolve_pending_subtab(unknown, false, Some(false), Some(true)),
                Some(("tailscale", None)),
                "unknown {unknown} should follow C1 default when only tailscale is available"
            );
            assert_eq!(
                resolve_pending_subtab(unknown, true, Some(false), Some(true)),
                Some(("tailscale", None)),
                "unknown {unknown} on remote should follow C1 default"
            );
            assert!(
                pending_subtab_uses_default(unknown, false),
                "unknown {unknown} should defer settling until status loads"
            );
        }
        assert!(pending_subtab_uses_default("TAB:Outline", true));
        assert!(!pending_subtab_uses_default("TAB:Outline", false));
        assert!(!pending_subtab_uses_default("tab:access", false));
        assert!(!pending_subtab_uses_default("sonarr", false));
        // D2: bare values (including names that match tab ids) are app ids focusing External access.
        for bare in ["wireguard", "tailscale", "outline", "access", "diagnostics"] {
            assert_eq!(
                resolve_pending_subtab(bare, false, None, None),
                Some(("access", Some(bare.to_string()))),
                "bare {bare} should focus app in access"
            );
            assert_eq!(
                resolve_pending_subtab(bare, true, Some(false), Some(true)),
                Some(("access", Some(bare.to_string()))),
                "bare {bare} on remote should focus app in access"
            );
        }
        assert_eq!(
            resolve_pending_subtab("  sonarr  ", false, None, None),
            Some(("access", Some("sonarr".to_string())))
        );
        assert_eq!(
            resolve_pending_subtab("  sonarr  ", true, Some(false), Some(true)),
            Some(("access", Some("sonarr".to_string())))
        );
        // Multi-byte UTF-8 app id never panics on prefix slicing.
        assert_eq!(
            resolve_pending_subtab("über-app", false, None, None),
            Some(("access", Some("über-app".to_string())))
        );
    }

    #[test]
    fn outline_summary_helpers_handle_singular_plural_polling_and_older_backend_errors() {
        assert_eq!(outline_key_count_key(0), "{n} access keys");
        assert_eq!(outline_key_count_key(1), "1 access key");
        assert_eq!(outline_key_count_key(2), "{n} access keys");
        assert_eq!(outline_key_count_key(42), "{n} access keys");

        assert_eq!(outline_error_tile_meta(404), ("Unavailable", "af-tag"));
        assert_eq!(
            outline_error_tile_meta(503),
            ("Error", "af-status af-status-bad")
        );
        assert_eq!(
            outline_error_tile_meta(500),
            ("Error", "af-status af-status-bad")
        );
        assert_eq!(
            outline_error_tile_meta(0),
            ("Error", "af-status af-status-bad")
        );

        assert!(should_poll_outline(true, false, true, None));
        assert!(should_poll_outline(true, false, true, Some(503)));
        assert!(!should_poll_outline(true, false, true, Some(404)));
        assert!(!should_poll_outline(true, true, true, None));
        assert!(!should_poll_outline(false, false, true, None));
        assert!(!should_poll_outline(true, false, false, None));
    }

    #[test]
    fn tailscale_strip_health_helpers_detect_pending_routes_and_key_expiry() {
        assert_eq!(tailscale_pending_route_count(&json!({})), 0);
        assert_eq!(
            tailscale_pending_route_count(&json!({
                "advertised_routes": ["10.66.66.0/24"]
            })),
            0
        );
        assert_eq!(
            tailscale_pending_route_count(&json!({
                "advertised_routes": ["10.66.66.0/24", "198.51.100.0/24", "198.51.100.0/24"],
                "approved_routes": ["10.66.66.0/24"]
            })),
            1
        );
        assert_eq!(pending_routes_key(1), "1 route awaiting approval");
        assert_eq!(pending_routes_key(2), "{n} routes awaiting approval");

        let now_ms = af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-02T12:00:00Z")
            .expect("valid timestamp");
        assert_eq!(tailscale_key_expiry_alert(&Value::Null, now_ms), None);
        assert_eq!(
            tailscale_key_expiry_alert(&json!({"key_expired": true}), now_ms),
            Some(("af-net-tile-sub af-net-tile-bad", "Key expired", None))
        );
        assert_eq!(
            tailscale_key_expiry_alert(&json!({"key_expiry": "2026-12-11T12:00:00Z"}), now_ms),
            Some((
                "af-net-tile-sub af-net-tile-warn",
                "Key expires in {n}d",
                Some(9)
            ))
        );
        assert_eq!(
            tailscale_key_expiry_alert(&json!({"key_expiry": "2026-12-02T18:00:00Z"}), now_ms),
            Some((
                "af-net-tile-sub af-net-tile-warn",
                "Key expires in {n}h",
                Some(6)
            ))
        );
        assert_eq!(
            tailscale_key_expiry_alert(&json!({"key_expiry": "2026-12-20T12:00:00Z"}), now_ms),
            None
        );
    }

    #[test]
    fn diagnostic_check_meta_classifies_pass_fail_pending_warn_and_info() {
        assert_eq!(
            diagnostic_check_meta(&json!({"name": "Service", "ok": true})),
            ("af-status af-status-ok", "Passed")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({"name": "Service", "ok": false})),
            ("af-status af-status-bad", "Failed")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "Subnet route approval",
                "detail": "198.51.100.0/24 awaiting approval in the Tailscale admin console"
            })),
            ("af-status af-status-warn", "Pending")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "Subnet route approval",
                "detail": "198.51.100.0/24 pending in admin console"
            })),
            ("af-status af-status-warn", "Pending")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "Tailscale connectivity",
                "detail": "Connectivity check unavailable: timeout"
            })),
            ("af-status af-status-warn", "Warning")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({"name": "Custom", "status": "warn"})),
            ("af-status af-status-warn", "Warning")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "UDP reachability",
                "detail": "Allow the configured WireGuard UDP port through the host and upstream firewall."
            })),
            ("af-tag", "Info")
        );
    }

    #[test]
    fn wireguard_address_items_splits_lists_and_comma_strings() {
        assert_eq!(
            wireguard_address_items(&json!({"addresses": ["10.66.66.1/24", "fd42:42:42::1/64"]})),
            vec!["10.66.66.1/24", "fd42:42:42::1/64"]
        );
        assert_eq!(
            wireguard_address_items(&json!({"address": "10.66.66.1/24, fd42:42:42::1/64"})),
            vec!["10.66.66.1/24", "fd42:42:42::1/64"]
        );
        assert!(wireguard_address_items(&Value::Null).is_empty());
    }

    #[test]
    fn default_network_tab_prefers_wireguard_unless_only_tailscale_is_available() {
        assert_eq!(default_network_tab(None, None), "wireguard");
        assert_eq!(default_network_tab(Some(true), Some(true)), "wireguard");
        assert_eq!(default_network_tab(Some(false), Some(false)), "wireguard");
        assert_eq!(default_network_tab(Some(false), Some(true)), "tailscale");
    }

    #[test]
    fn diagnostics_empty_checks_copy_hints_when_runner_is_not_available() {
        assert_eq!(
            diagnostics_empty_checks_key(Some(true)),
            "No diagnostic checks reported"
        );
        assert_eq!(
            diagnostics_empty_checks_key(Some(false)),
            "No diagnostic checks reported. Choose Run diagnostics to request a check."
        );
        assert_eq!(
            diagnostics_empty_checks_key(None),
            "No diagnostic checks reported. Choose Run diagnostics to request a check."
        );
    }

    #[test]
    fn network_tabs_trailing_overflow_tracks_scroll_position() {
        assert!(!has_leading_overflow(0));
        assert!(!has_leading_overflow(1));
        assert!(has_leading_overflow(2));
        assert!(has_leading_overflow(60));

        assert!(!has_trailing_overflow(0, 0, 0));
        assert!(!has_trailing_overflow(400, 400, 0));
        assert!(!has_trailing_overflow(401, 400, 0));
        assert!(has_trailing_overflow(520, 400, 0));
        assert!(has_trailing_overflow(520, 400, 60));
        assert!(!has_trailing_overflow(520, 400, 119));
        assert!(!has_trailing_overflow(520, 400, 120));
    }

    #[test]
    fn active_tab_scroll_delta_clears_the_trailing_fade() {
        // Fully visible and clear of both the 24px leading and 40px trailing fades: no scroll.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 100.0, 200.0, TAB_FADE_START_PX, TAB_FADE_PX),
            0.0
        );
        // Last tab ends under the trailing fade: scroll right until it clears it.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 290.0, 370.0, TAB_FADE_START_PX, TAB_FADE_PX),
            36.0
        );
        // Partly off the right edge: scroll right by the hidden part plus the trailing fade.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 340.0, 420.0, TAB_FADE_START_PX, TAB_FADE_PX),
            86.0
        );
        // Starts under the leading fade: scroll left until it clears the 24px leading fade.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 24.0, 110.0, TAB_FADE_START_PX, TAB_FADE_PX),
            -16.0
        );
        // Scrolled past on the left: scroll back left by the hidden part plus the leading fade.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, -20.0, 60.0, TAB_FADE_START_PX, TAB_FADE_PX),
            -60.0
        );
    }

    #[test]
    fn network_contracts_tolerate_malformed_and_legacy_fields_without_blanking() {
        use crate::tabs::contracts::{
            decode, IngressConfig, NetworkStatus, TailscaleStatus, WireGuardStatus,
        };

        // One malformed field must not blank sibling fields.
        let status = decode::<NetworkStatus>(&json!({
            "runner_available": true,
            "wireguard_available": "invalid-bool",
            "tailscale_available": 1,
            "platform": "linux",
            "checked_at": {"unexpected": true},
            "wireguard": null
        }));
        assert_eq!(status.runner_available, Some(true));
        assert_eq!(status.wireguard_available, None);
        assert_eq!(status.tailscale_available, Some(true));
        assert_eq!(status.platform, "linux");
        assert_eq!(status.checked_at, "");
        assert_eq!(status.extra["wireguard"], Value::Null);

        let wg = decode::<WireGuardStatus>(&json!({
            "installed": "true",
            "state": "running",
            "interface": "wg0",
            "listen_port": 51820,
            "address": ["10.66.66.1/24", null, {"bad": 1}],
            "public_key": "server-key",
            "next_ip": "10.66.66.2/32",
            "error": ["not-a-string"]
        }));
        assert!(wg.installed);
        assert_eq!(wg.state, "running");
        assert_eq!(wg.interface, "wg0");
        assert_eq!(wg.listen_port, "51820");
        assert_eq!(wg.addresses.joined(), "10.66.66.1/24");
        assert_eq!(wg.public_key, "server-key");
        assert_eq!(wg.next_ip, "10.66.66.2/32");
        assert_eq!(wg.error, "");

        // Older runner JSON without new Tailscale fields (version, magic_dns_suffix, approved_routes).
        let legacy_ts = decode::<TailscaleStatus>(&json!({
            "installed": true,
            "state": "running",
            "tailnet_name": "example.ts.net",
            "advertise_exit_node": "yes",
            "exit_node": "100.64.0.2",
            "magic_dns": "invalid"
        }));
        assert!(legacy_ts.installed);
        assert_eq!(legacy_ts.state, "running");
        assert_eq!(legacy_ts.tailnet_name, "example.ts.net");
        assert!(legacy_ts.advertise_exit_node);
        assert_eq!(legacy_ts.exit_node, "100.64.0.2");
        assert!(!legacy_ts.magic_dns);
        assert_eq!(legacy_ts.version, "");
        assert_eq!(legacy_ts.magic_dns_suffix, "");
        assert_eq!(legacy_ts.approved_routes, None);

        // Present approved_routes distinguishes Some([]) from absent None.
        let newer_ts = decode::<TailscaleStatus>(&json!({
            "state": "running",
            "version": "1.78.1",
            "magic_dns_suffix": "taildaac11.ts.net",
            "approved_routes": ["192.168.1.0/24"]
        }));
        assert_eq!(newer_ts.version, "1.78.1");
        assert_eq!(newer_ts.magic_dns_suffix, "taildaac11.ts.net");
        assert_eq!(
            newer_ts.approved_routes,
            Some(vec!["192.168.1.0/24".to_string()])
        );

        let ingress = decode::<IngressConfig>(&json!({
            "appName": "sonarr",
            "publicDomain": "sonarr.example.com",
            "externalAccessEnabled": "true",
            "tlsEnabled": 1,
            "listenPort": "not-a-port"
        }));
        assert_eq!(ingress.app_name, "sonarr");
        assert_eq!(ingress.public_domain, "sonarr.example.com");
        assert!(ingress.external_access_enabled);
        assert!(ingress.tls_enabled);
        assert_eq!(ingress.listen_port, 0);
    }
}
