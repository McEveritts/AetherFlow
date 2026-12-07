use super::settings::{
    download_text, draft_value, edit, encode, poll_resource_when, text, DraftCheck, DraftInput,
    DraftSelect, JsonDraft, ResourceFeedback,
};
use crate::state::{
    app, json_rows, owned_resource_reads, run_resource_read, use_api, use_api_when, ApiResource,
    PeerArea, ResourceReads, TabId,
};
use crate::tabs::l10n::{fmt_or_dash, fmt_time, render_text_with_mono_tokens, tt, tt_with};
use crate::tabs::l10n::{ConfirmDialog, DataGrid, EmptyState, Modal, TabPanel};
use af_web_core::{api::ApiClient, draft::FormDraft, models::AppIngressConfig};
use af_web_ui::{GridColumn, GridCountLabel, Icon, IconName, QrCodeSvg, TabCount, TabsBar};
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
use outline::{classify_outline_status, outline_state_meta, OutlineSettings, OutlineState};
mod tailscale_ingress;
use tailscale_ingress::*;

/// How far to scroll the tab strip so the selected tab is fully visible inside
/// its horizontal scroll viewport. Negative scrolls left, positive scrolls right.
fn active_tab_scroll_delta(
    list_left: f64,
    list_right: f64,
    item_left: f64,
    item_right: f64,
    leading_pad: f64,
    trailing_pad: f64,
) -> f64 {
    if item_left < list_left + leading_pad {
        item_left - (list_left + leading_pad)
    } else if item_right > list_right - trailing_pad {
        item_right - (list_right - trailing_pad)
    } else {
        0.0
    }
}

pub(crate) fn strip_tab_prefix(raw: &str) -> Option<&str> {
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
        ("Unavailable", "idle")
    } else {
        ("Error", "bad")
    }
}

fn v2_tone_from_badge_class(cls: &str) -> &'static str {
    if cls.contains("ok") {
        "ok"
    } else if cls.contains("warn") {
        "warn"
    } else if cls.contains("bad") {
        "bad"
    } else {
        "idle"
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

fn tailscale_state_v2_meta(state: &str) -> (&'static str, &'static str) {
    match state.trim() {
        "running" => ("Running", "ok"),
        "needs_login" => ("Needs login", "warn"),
        "needs_approval" => ("Needs approval", "warn"),
        "stopped" => ("Stopped", "idle"),
        "error" => ("Error", "bad"),
        "not_installed" => ("Not installed", "idle"),
        _ => ("Unknown", "idle"),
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

fn tailscale_warning_count(ts: &Value, now_ms: f64) -> usize {
    if !ts.is_object() {
        return 0;
    }
    let pending = tailscale_pending_route_count(ts);
    let expiry = usize::from(
        tailscale_key_expiry_status(&ts["self"], now_ms).is_some_and(|status| status.is_warn),
    );
    let state_warn = usize::from(matches!(
        text(ts, "state").trim(),
        "needs_login" | "needs_approval" | "error"
    ));
    pending + expiry + state_warn
}

fn diagnostic_check_meta(check: &Value) -> (&'static str, &'static str) {
    match check.get("ok").and_then(Value::as_bool) {
        Some(true) => return ("ok", "Passed"),
        Some(false) => return ("bad", "Failed"),
        None => {}
    }
    for field in ["state", "status", "severity", "level"] {
        if let Some(raw) = check.get(field).and_then(Value::as_str) {
            match raw.trim().to_ascii_lowercase().as_str() {
                "pending" | "awaiting_approval" | "awaiting-approval" => {
                    return ("warn", "Pending");
                }
                "warn" | "warning" | "degraded" => {
                    return ("warn", "Warning");
                }
                "ok" | "pass" | "passed" => {
                    return ("ok", "Passed");
                }
                "fail" | "failed" | "error" => {
                    return ("bad", "Failed");
                }
                _ => {}
            }
        }
    }
    if check.get("pending").and_then(Value::as_bool) == Some(true) {
        return ("warn", "Pending");
    }
    if check.get("warn").and_then(Value::as_bool) == Some(true) {
        return ("warn", "Warning");
    }
    let detail = text(check, "detail").to_ascii_lowercase();
    if detail.contains("awaiting approval") || detail.contains("pending") {
        return ("warn", "Pending");
    }
    if detail.contains("warning") || detail.contains("unavailable") || detail.contains("expired") {
        return ("warn", "Warning");
    }
    ("idle", "Info")
}

/// A tile meta line built from several parts. Multiple parts use `.af-v2-inline-list` so
/// separators (`·`) are drawn by CSS `::before` and clipped if a wrapped item starts on a new line.
fn render_tile_meta_parts(parts: Vec<String>) -> AnyView {
    let title = parts.join(" · ");
    if parts.len() <= 1 {
        let single = parts.into_iter().next().unwrap_or_default();
        return view! {
            <span class="af-v2-tile-meta af-net-tile-meta-wrap tabular-nums" title=title>
                {single}
            </span>
        }
        .into_any();
    }
    view! {
        <span class="af-v2-tile-meta af-v2-inline-list af-net-tile-meta-wrap tabular-nums" title=title>
            {parts
                .into_iter()
                .map(|part| view! { <span>{part}</span> })
                .collect_view()}
        </span>
    }
    .into_any()
}

fn render_metric_value(text: String) -> AnyView {
    if let Some((num, rest)) = split_leading_number(&text) {
        let num = num.to_string();
        let rest = rest.to_string();
        view! {
            <span class="af-v2-tile-value tabular-nums">
                <span>{num}</span>
                <span class="af-v2-tile-unit">{rest}</span>
            </span>
        }
        .into_any()
    } else {
        view! {
            <span class="af-v2-tile-value tabular-nums">{text}</span>
        }
        .into_any()
    }
}

fn runner_down_tile(context: crate::state::AppContext) -> AnyView {
    view! {
        <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
        <span class="af-v2-tile-meta">{tt(context, "Runner unavailable")}</span>
    }
    .into_any()
}

fn render_lede(context: crate::state::AppContext, v: &Value) -> AnyView {
    let decoded = crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(v);
    let mut items: Vec<AnyView> = Vec::new();
    let os = decoded.platform.trim();
    if !os.is_empty() {
        let os = os.to_string();
        items.push(view! { <span>{os}</span> }.into_any());
    }
    match decoded.runner_available {
        Some(true) => items.push(
            view! {
                <span class="af-v2-status" data-tone="ok">
                    <span class="af-v2-dot" data-tone="ok" aria-hidden="true"></span>
                    <span>{tt(context, "Runner available")}</span>
                </span>
            }
            .into_any(),
        ),
        Some(false) => items.push(
            view! {
                <span class="af-v2-status" data-tone="warn">
                    <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                    <span>{tt(context, "Runner unavailable")}</span>
                </span>
            }
            .into_any(),
        ),
        None if v.is_object() => items.push(
            view! {
                <span class="af-v2-status" data-tone="idle">
                    <span class="af-v2-dot" data-tone="idle" aria-hidden="true"></span>
                    <span>{tt(context, "Runner status unknown")}</span>
                </span>
            }
            .into_any(),
        ),
        None => {}
    }
    let updated = fmt_time(context, &decoded.checked_at);
    if !updated.trim().is_empty() {
        let label = tt_with(context, "Updated {time}", &[("time", updated.trim())]);
        items.push(view! { <span>{label}</span> }.into_any());
    }
    if items.is_empty() {
        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
    }
    let mut joined: Vec<AnyView> = Vec::with_capacity(items.len() * 2 - 1);
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            joined.push(view! { <span class="af-v2-sep" aria-hidden="true">"·"</span> }.into_any());
        }
        joined.push(item);
    }
    joined.into_any()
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

    let tablist_ref = NodeRef::<leptos::html::Div>::new();
    // Keep the selected tab visible inside the horizontal tab strip on narrow screens
    // without scrolling the page or changing Tab order.
    Effect::new(move |_| {
        let _ = active.get();
        let Some(window) = web_sys::window() else {
            return;
        };
        let callback = Closure::once_into_js(move || {
            let Some(list) = tablist_ref.try_get_untracked().flatten() else {
                return;
            };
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
                8.0,
                8.0,
            );
            if delta != 0.0 {
                let next_scroll = (list.scroll_left() + delta.round() as i32).max(0);
                if next_scroll != list.scroll_left() {
                    list.set_scroll_left(next_scroll);
                }
            }
        });
        let _ = window.request_animation_frame(callback.unchecked_ref());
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
    // Tile body while VPN data cannot be shown: a bare dash, or a dash that says
    // why when the runner is down.
    let unready_vpn_tile = move || {
        if can_read_network.get() && runner_unavailable.get() {
            runner_down_tile(context)
        } else {
            view! { <span class="af-v2-tile-value">{fmt_or_dash("")}</span> }.into_any()
        }
    };

    let tab_defs = Memo::new(move |_| {
        let mut tabs = vec![
            ("wireguard".to_string(), "WireGuard".to_string()),
            ("tailscale".to_string(), "Tailscale".to_string()),
        ];
        if !context.is_remote() {
            tabs.push(("outline".to_string(), "Outline".to_string()));
        }
        tabs.push(("access".to_string(), "External access".to_string()));
        tabs.push(("diagnostics".to_string(), "Diagnostics".to_string()));
        tabs
    });

    let tab_counts = Signal::derive(move || {
        let mut counts = Vec::new();
        if vpn_summary_ready.get() {
            if let Some(n) = status
                .data
                .with(|v| v["wireguard"]["peers"].as_array().map(Vec::len))
            {
                counts.push(("wireguard".to_string(), TabCount::neutral(n)));
            }
            let ts_warnings = status
                .data
                .with(|v| tailscale_warning_count(&v["tailscale"], now_ms()));
            if ts_warnings > 0 {
                counts.push(("tailscale".to_string(), TabCount::warn(ts_warnings)));
            }
        }
        if !context.is_remote()
            && can_read_outline.get()
            && !runner_unavailable.get()
            && outline.error.with(Option::is_none)
        {
            if let Some(n) = outline.data.with(|v| v["key_count"].as_u64()) {
                counts.push(("outline".to_string(), TabCount::neutral(n)));
            }
        }
        if can_read_network.get() && !configs.data.with(Value::is_null) {
            let public = configs.data.with(|v| {
                ingress_rows(v)
                    .iter()
                    .filter(|r| r["externalAccessEnabled"].as_bool() == Some(true))
                    .count()
            });
            counts.push(("access".to_string(), TabCount::neutral(public)));
        }
        counts
    });

    view! {
        <section class="af-page af-network" data-ui="v2">
            <Show
                when=move || context.is_admin()
                fallback=move || {
                    view! {
                        <EmptyState title="Common.adminRequired" />
                    }
                }
            >
                <header class="af-v2-page-head">
                    <div class="min-w-0">
                        <h2 class="af-v2-page-title">
                            {move || tt(context, "Network")}
                        </h2>
                        <div
                            class="af-v2-lede"
                            title=move || status.data.with(|v| text(v, "checked_at"))
                        >
                            {move || status.data.with(|v| render_lede(context, v))}
                        </div>
                    </div>
                    <div class="af-v2-page-actions">
                        <button
                            type="button"
                            class="af-btn"
                            data-variant="ghost"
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
                            <Icon name=IconName::RefreshCw />
                            <span>{move || tt(context, "Common.refresh")}</span>
                        </button>
                    </div>
                </header>
                <Show when=move || can_read_network.get() && !context.can_write_area(PeerArea::Network)>
                    <div role="note" class="af-v2-callout" data-tone="info">
                        <Icon name=IconName::CircleAlert />
                        <div class="af-v2-callout-body">
                            {move || context.area_block_reason(PeerArea::Network, true).unwrap_or_default()}
                        </div>
                    </div>
                </Show>
                <ResourceFeedback resource=status />
                <Show when=move || can_read_network.get() && runner_unavailable.get()>
                    <div
                        role="status"
                        class="af-v2-callout"
                        data-tone="warn"
                        data-testid="net-runner-unavailable"
                    >
                        <Icon name=IconName::TriangleAlert />
                        <div class="min-w-0">
                            <p class="af-v2-callout-title">
                                {move || tt(context, "VPN runner unavailable")}
                            </p>
                            <p class="af-v2-callout-body">
                                {move || {
                                    let message = status.data.with(runner_unavailable_message);
                                    let message = if message.is_empty() {
                                        tt(context, "Privileged VPN runner is unavailable.")
                                    } else {
                                        message
                                    };
                                    split_path_runs(&message)
                                        .into_iter()
                                        .map(|(run, is_path)| {
                                            if is_path {
                                                view! { <span class="af-v2-mono">{run}</span> }
                                                    .into_any()
                                            } else {
                                                run.into_any()
                                            }
                                        })
                                        .collect_view()
                                }}
                            </p>
                        </div>
                    </div>
                </Show>
                <section
                    role="region"
                    aria-label=move || tt(context, "Network summary")
                    class="af-v2-strip"
                    data-cols=move || context.is_remote().then_some("5")
                >
                    <button
                        type="button"
                        class="af-v2-tile"
                        data-testid="net-summary-wireguard"
                        aria-current=move || (active.get() == "wireguard").then_some("true")
                        on:click=move |_| active.set("wireguard".to_string())
                    >
                        <span class="af-v2-tile-label">
                            <Icon name=IconName::Shield />
                            <span>{move || tt(context, "WireGuard")}</span>
                        </span>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return unready_vpn_tile();
                            }
                            let (label, tone, meta) = status.data.with(|v| {
                                let wg = crate::tabs::contracts::decode::<
                                    crate::tabs::contracts::WireGuardStatus,
                                >(&v["wireguard"]);
                                let (label, tone) = wireguard_state_v2_meta(&wg.state);
                                let mut parts = Vec::new();
                                if !wg.interface.trim().is_empty() {
                                    parts.push(wg.interface.trim().to_string());
                                }
                                let port = wg.listen_port.trim();
                                if !port.is_empty() && port != "0" {
                                    parts.push(tt_with(context, "{port}/UDP", &[("port", port)]));
                                }
                                (label, tone.unwrap_or("idle"), parts.join(" · "))
                            });
                            view! {
                                <span class="af-v2-tile-value">
                                    <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                    <span>{tt(context, label)}</span>
                                </span>
                                {(!meta.is_empty()).then(|| {
                                    let meta_title = meta.clone();
                                    view! {
                                        <span class="af-v2-tile-meta af-v2-mono" title=meta_title>
                                            {meta}
                                        </span>
                                    }
                                })}
                            }
                            .into_any()
                        }}
                    </button>
                    <button
                        type="button"
                        class="af-v2-tile"
                        data-testid="net-summary-wg-peers"
                        on:click=move |_| active.set("wireguard".to_string())
                    >
                        <span class="af-v2-tile-label">
                            <Icon name=IconName::Laptop />
                            <span>{move || tt(context, "WireGuard peers")}</span>
                        </span>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return unready_vpn_tile();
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
                                    "{connected} of {total} connected",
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
                            let sub_title = sub_text.clone();
                            view! {
                                {render_metric_value(value_text)}
                                <span class="af-v2-tile-meta tabular-nums" title=sub_title>
                                    {sub_text}
                                </span>
                            }
                            .into_any()
                        }}
                    </button>
                    <button
                        type="button"
                        class="af-v2-tile"
                        data-testid="net-summary-tailscale"
                        aria-current=move || (active.get() == "tailscale").then_some("true")
                        on:click=move |_| active.set("tailscale".to_string())
                    >
                        <span class="af-v2-tile-label">
                            <Icon name=IconName::Network />
                            <span>{move || tt(context, "Tailscale")}</span>
                        </span>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return unready_vpn_tile();
                            }
                            let (label, tone, meta, expiry_alert) = status.data.with(|v| {
                                let ts_val = &v["tailscale"];
                                let ts = crate::tabs::contracts::decode::<
                                    crate::tabs::contracts::TailscaleStatus,
                                >(ts_val);
                                let (label, tone) = tailscale_state_v2_meta(&ts.state);
                                let meta = tailscale_self_parts(ts_val).join(" · ");
                                let alert = tailscale_key_expiry_status(&ts_val["self"], now_ms())
                                    .filter(|expiry| expiry.is_warn)
                                    .map(|expiry| {
                                        (
                                            expiry.v2_tone().unwrap_or("warn"),
                                            expiry.render_summary(context),
                                        )
                                    });
                                (label, tone, meta, alert)
                            });
                            let has_alert = expiry_alert.is_some();
                            let displaced_meta = (has_alert && !meta.is_empty()).then(|| meta.clone());
                            let visible_meta = (!has_alert && !meta.is_empty()).then_some(meta);
                            view! {
                                <span class="af-v2-tile-value">
                                    <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                    <span>{tt(context, label)}</span>
                                </span>
                                {displaced_meta.map(|hidden_meta| view! {
                                    <span class="sr-only">{" "}{hidden_meta}{" "}</span>
                                })}
                                {visible_meta.map(|meta| {
                                    let meta_title = meta.clone();
                                    view! {
                                        <span class="af-v2-tile-meta af-v2-mono" title=meta_title>
                                            {meta}
                                        </span>
                                    }
                                })}
                                {expiry_alert.map(|(alert_tone, text)| {
                                    let alert_title = text.clone();
                                    view! {
                                        <span class="af-v2-tile-note" data-tone=alert_tone title=alert_title>
                                            <Icon name=IconName::Clock />
                                            <span>{text}</span>
                                        </span>
                                    }
                                })}
                            }
                            .into_any()
                        }}
                    </button>
                    <button
                        type="button"
                        class="af-v2-tile"
                        data-testid="net-summary-tailnet"
                        on:click=move |_| active.set("tailscale".to_string())
                    >
                        <span class="af-v2-tile-label">
                            <Icon name=IconName::Route />
                            <span>{move || tt(context, "Tailnet")}</span>
                        </span>
                        {move || {
                            if !vpn_summary_ready.get() {
                                return unready_vpn_tile();
                            }
                            let (value_text, meta, pending_alert) = status.data.with(|v| {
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
                                    "{online} of {total} online",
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
                                let mut parts = vec![routing];
                                if ts.advertise_exit_node {
                                    parts.push(tt(context, "Offers exit node"));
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
                                (value, parts.join(" · "), pending_alert)
                            });
                            let has_alert = pending_alert.is_some();
                            let displaced_meta = (has_alert && !meta.is_empty()).then(|| meta.clone());
                            let visible_meta = (!has_alert && !meta.is_empty()).then_some(meta);
                            view! {
                                {render_metric_value(value_text)}
                                {displaced_meta.map(|hidden_meta| view! {
                                    <span class="sr-only">{" "}{hidden_meta}{" "}</span>
                                })}
                                {visible_meta.map(|meta| {
                                    let meta_title = meta.clone();
                                    view! {
                                        <span class="af-v2-tile-meta" title=meta_title>{meta}</span>
                                    }
                                })}
                                {pending_alert.map(|text| {
                                    let alert_title = text.clone();
                                    view! {
                                        <span class="af-v2-tile-note" data-tone="warn" title=alert_title>
                                            <Icon name=IconName::TriangleAlert />
                                            <span>{text}</span>
                                        </span>
                                    }
                                })}
                            }
                            .into_any()
                        }}
                    </button>
                    <Show when=move || !context.is_remote()>
                        <button
                            type="button"
                            class="af-v2-tile"
                            data-testid="net-summary-outline"
                            aria-current=move || (active.get() == "outline").then_some("true")
                            on:click=move |_| active.set("outline".to_string())
                        >
                            <span class="af-v2-tile-label">
                                <Icon name=IconName::Key />
                                <span>{move || tt(context, "Outline")}</span>
                            </span>
                            {move || {
                                if !can_read_outline.get() {
                                    return view! {
                                        <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                                    }
                                    .into_any();
                                }
                                if runner_unavailable.get() {
                                    return runner_down_tile(context);
                                }
                                if let Some(error_status) = outline
                                    .error
                                    .with(|err| err.as_ref().map(|e| e.status))
                                {
                                    let (label, tone) = outline_error_tile_meta(error_status);
                                    return view! {
                                        <span class="af-v2-tile-value">
                                            <span
                                                class="af-v2-dot"
                                                data-tone=tone
                                                aria-hidden="true"
                                            ></span>
                                            <span>{tt(context, label)}</span>
                                        </span>
                                    }
                                    .into_any();
                                }
                                if outline.data.with(Value::is_null) {
                                    return view! {
                                        <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                                    }
                                    .into_any();
                                }
                                let (label, tone, parts) = outline.data.with(|v| {
                                    let state = classify_outline_status(v);
                                    let (label, tone_cls) = outline_state_meta(state);
                                    let tone = v2_tone_from_badge_class(tone_cls);
                                    if state == OutlineState::NotInstalled {
                                        let hint = tt(context, "Available in Marketplace");
                                        return (label, tone, vec![hint]);
                                    }
                                    let mut parts = Vec::new();
                                    if let Some(count) = v["key_count"].as_u64() {
                                        let key = outline_key_count_key(count);
                                        parts.push(if count == 1 {
                                            tt(context, key)
                                        } else {
                                            tt_with(context, key, &[("n", &count.to_string())])
                                        });
                                    }
                                    if let Some(bytes) = v["transfer_30d_bytes"].as_u64() {
                                        parts.push(tt_with(
                                            context,
                                            "{bytes} / 30 d",
                                            &[(
                                                "bytes",
                                                &fmt_decimal_bytes(context, bytes as f64),
                                            )],
                                        ));
                                    }
                                    (label, tone, parts)
                                });
                                view! {
                                    <span class="af-v2-tile-value">
                                        <span
                                            class="af-v2-dot"
                                            data-tone=tone
                                            aria-hidden="true"
                                        ></span>
                                        <span>{tt(context, label)}</span>
                                    </span>
                                    {(!parts.is_empty()).then(|| render_tile_meta_parts(parts))}
                                }
                                .into_any()
                            }}
                        </button>
                    </Show>
                    <button
                        type="button"
                        class="af-v2-tile"
                        data-testid="net-summary-access"
                        aria-current=move || (active.get() == "access").then_some("true")
                        on:click=move |_| active.set("access".to_string())
                    >
                        <span class="af-v2-tile-label">
                            <Icon name=IconName::Globe />
                            <span>{move || tt(context, "External access")}</span>
                        </span>
                        {move || {
                            if !can_read_network.get() || configs.data.with(Value::is_null) {
                                return view! {
                                    <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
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
                            let sub_title = sub_text.clone();
                            view! {
                                {render_metric_value(value_text)}
                                <span class="af-v2-tile-meta tabular-nums" title=sub_title>
                                    {sub_text}
                                </span>
                            }
                            .into_any()
                        }}
                    </button>
                </section>
                <TabsBar
                    id_prefix="network"
                    active=active
                    v2=true
                    // `TabsBar` translates the catalog key itself.
                    aria_label=Signal::derive(|| "Network sections".to_string())
                    tabs=tab_defs
                    counts=tab_counts
                    tablist_ref=tablist_ref
                />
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
        <div class="min-w-0 max-w-full">
            <section class="af-v2-section min-w-0 max-w-full">
                <div class="af-v2-section-head">
                    <h3>{move || tt(context, "Diagnostics")}</h3>
                    <div
                        role="group"
                        aria-label=move || tt(context, "VPN diagnostic provider")
                        class="af-v2-seg"
                    >
                        <button
                            type="button"
                            aria-pressed=move || (provider.get() == "wireguard").to_string()
                            on:click=move |_| provider.set("wireguard".to_string())
                        >
                            {move || tt(context, "WireGuard")}
                        </button>
                        <button
                            type="button"
                            aria-pressed=move || (provider.get() == "tailscale").to_string()
                            on:click=move |_| provider.set("tailscale".to_string())
                        >
                            {move || tt(context, "Tailscale")}
                        </button>
                    </div>
                    <div class="af-v2-section-actions">
                        <button
                            type="button"
                            class="af-btn"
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
                            <Icon name=IconName::RefreshCw />
                            <span>{move || tt(context, "Run diagnostics")}</span>
                        </button>
                    </div>
                </div>
                <ResourceFeedback resource=hardware />
                <ResourceFeedback resource=diagnostics />
            </section>

            <section class="af-v2-section min-w-0 max-w-full">
                <div class="af-v2-section-head">
                    <h3>{move || tt(context, "Firewall and connectivity checks")}</h3>
                </div>
                <div class="af-v2-panel">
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
                                <div class="af-v2-empty">
                                    {tt(context, diagnostics_empty_checks_key(runner_available))}
                                </div>
                            }
                            .into_any();
                        }
                        view! {
                            <div class="af-v2-rows af-net-checks">
                                {list
                                    .into_iter()
                                    .map(|check| {
                                        let (tone, status_key) = diagnostic_check_meta(&check);
                                        let status_label = tt(context, status_key);
                                        let name = fmt_or_dash(&text(&check, "name"));
                                        let detail = text(&check, "detail");
                                        let detail_display = if detail.trim().is_empty() {
                                            String::new()
                                        } else {
                                            fmt_time(context, detail.trim())
                                        };
                                        view! {
                                            <div class="af-v2-row af-net-check-row">
                                                <div class="min-w-0">
                                                    <div class="af-v2-row-title">
                                                        {render_text_with_mono_tokens(&name, &["wg0", "afpeer0"])}
                                                    </div>
                                                    {(!detail_display.is_empty()).then(|| view! {
                                                        <div class="af-v2-row-desc break-words">
                                                            {render_text_with_mono_tokens(&detail_display, &["wg0", "afpeer0"])}
                                                        </div>
                                                    })}
                                                </div>
                                                <span class="af-v2-status af-net-check-status" data-tone=tone>
                                                    <span
                                                        class="af-v2-dot"
                                                        data-tone=tone
                                                        aria-hidden="true"
                                                    ></span>
                                                    <span>{status_label}</span>
                                                </span>
                                            </div>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                        }
                        .into_any()
                    }}
                </div>
            </section>

            <section class="af-v2-section min-w-0 max-w-full">
                <div class="af-v2-section-head">
                    <h3>{move || tt(context, "Host network adapters")}</h3>
                </div>
                <div class="af-v2-panel">
                    <DataGrid
                        v2=true
                        label="Host network adapters"
                        rows=interfaces
                        count_label=GridCountLabel::new("1 adapter", "{n} adapters")
                        search_placeholder="Filter adapters"
                        columns=vec![
                            GridColumn::new("name", "Interface").primary().with_class("af-net-iface-col"),
                            GridColumn::new("mac", "MAC").with_class("af-v2-mono af-net-mac-col"),
                            GridColumn::new("vendor", "Vendor").medium(),
                            GridColumn::new("product", "Adapter").wide(),
                        ]
                    />
                </div>
            </section>

            <Show when=move || diagnostics.data.with(|v| !text(v, "logs").trim().is_empty())>
                <section class="af-v2-section min-w-0 max-w-full">
                    <div class="af-v2-panel af-net-log-panel">
                        <details class="af-v2-disclosure af-net-log-details">
                            <summary class="af-disclosure">
                                <Icon name=IconName::ChevronRight class="af-v2-disclosure-chevron" />
                                <span>{move || tt(context, "Daemon log")}</span>
                            </summary>
                            <pre class="af-code af-v2-scroll af-net-log-pre">
                                {move || diagnostics.data.with(|v| text(v, "logs"))}
                            </pre>
                        </details>
                    </div>
                </section>
            </Show>

            <p class="af-net-diag-footnote">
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
        </div>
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
            assert!(wireguard_address_items(&value).is_empty());
            assert_eq!(wireguard_public_key(&value), "Not generated");
        }
        let configured = json!({"listen_port":51820,"addresses":["10.0.0.1/24","fd00::1/64"],"public_key":"server-key"});
        assert_eq!(wireguard_listen(&configured), "51820 / UDP");
        assert_eq!(
            wireguard_address_items(&configured),
            vec!["10.0.0.1/24", "fd00::1/64"]
        );
        assert_eq!(
            wireguard_address_items(&json!({"address":"10.1.0.1/24"})),
            vec!["10.1.0.1/24"]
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
        // Remote context falls back to the initial tab default and never treats "tab:outline" as a focused app.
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
        // Case-insensitive trimmed `tab:` prefix and id matching.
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
        // Unknown `tab:<x>` selects the default tab and never focuses an app.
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
                "unknown {unknown} should follow default tab when only tailscale is available"
            );
            assert_eq!(
                resolve_pending_subtab(unknown, true, Some(false), Some(true)),
                Some(("tailscale", None)),
                "unknown {unknown} on remote should follow default tab"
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
        // Bare values (including names that match tab ids) are app ids focusing External access.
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

        assert_eq!(outline_error_tile_meta(404), ("Unavailable", "idle"));
        assert_eq!(outline_error_tile_meta(503), ("Error", "bad"));
        assert_eq!(outline_error_tile_meta(500), ("Error", "bad"));
        assert_eq!(outline_error_tile_meta(0), ("Error", "bad"));

        assert_eq!(v2_tone_from_badge_class("af-status af-status-ok"), "ok");
        assert_eq!(v2_tone_from_badge_class("af-status af-status-warn"), "warn");
        assert_eq!(v2_tone_from_badge_class("af-status af-status-bad"), "bad");
        assert_eq!(v2_tone_from_badge_class("af-tag"), "idle");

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
        assert_eq!(tailscale_key_expiry_status(&Value::Null, now_ms), None);
        assert_eq!(
            tailscale_key_expiry_status(&json!({"key_expired": true}), now_ms)
                .map(|s| (s.v2_tone(), s.summary_key())),
            Some((Some("bad"), ("Key expired", None)))
        );
        assert_eq!(
            tailscale_key_expiry_status(&json!({"key_expiry": "2026-12-11T12:00:00Z"}), now_ms)
                .map(|s| (s.is_warn, s.v2_tone(), s.summary_key())),
            Some((true, Some("warn"), ("Key expires in {n} days", Some(9))))
        );
        assert_eq!(
            tailscale_key_expiry_status(&json!({"key_expiry": "2026-12-02T18:00:00Z"}), now_ms)
                .map(|s| (s.is_warn, s.v2_tone(), s.summary_key())),
            Some((true, Some("warn"), ("Key expires today", None)))
        );
        assert_eq!(
            tailscale_key_expiry_status(&json!({"key_expiry": "2026-12-20T12:00:00Z"}), now_ms)
                .map(|s| s.is_warn),
            Some(false)
        );

        assert_eq!(
            tailscale_warning_count(
                &json!({
                    "state": "running",
                    "advertised_routes": ["10.66.66.0/24", "198.51.100.0/24"],
                    "approved_routes": ["10.66.66.0/24"],
                    "self": {"key_expiry": "2026-12-11T12:00:00Z"}
                }),
                now_ms
            ),
            2
        );
        assert_eq!(
            tailscale_warning_count(
                &json!({
                    "state": "running",
                    "self": {"key_expiry": "2026-12-20T12:00:00Z"}
                }),
                now_ms
            ),
            0
        );
        assert_eq!(
            tailscale_warning_count(&json!({"state": "needs_login"}), now_ms),
            1
        );
        assert_eq!(
            tailscale_warning_count(&json!({"state": "running"}), now_ms),
            0
        );
    }

    #[test]
    fn diagnostic_check_meta_classifies_pass_fail_pending_warn_and_info() {
        assert_eq!(
            diagnostic_check_meta(&json!({"name": "Service", "ok": true})),
            ("ok", "Passed")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({"name": "Service", "ok": false})),
            ("bad", "Failed")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "Subnet route approval",
                "detail": "198.51.100.0/24 awaiting approval in the Tailscale admin console"
            })),
            ("warn", "Pending")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "Subnet route approval",
                "detail": "198.51.100.0/24 pending in admin console"
            })),
            ("warn", "Pending")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "Tailscale connectivity",
                "detail": "Connectivity check unavailable: timeout"
            })),
            ("warn", "Warning")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({"name": "Custom", "status": "warn"})),
            ("warn", "Warning")
        );
        assert_eq!(
            diagnostic_check_meta(&json!({
                "name": "UDP reachability",
                "detail": "Allow the configured WireGuard UDP port through the host and upstream firewall."
            })),
            ("idle", "Info")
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
    fn active_tab_scroll_delta_clears_the_padding() {
        // Fully visible and clear of both 8px pads: no scroll.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 100.0, 200.0, 8.0, 8.0),
            0.0
        );
        // Last tab ends under the trailing pad: scroll right until it clears it.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 290.0, 370.0, 8.0, 8.0),
            4.0
        );
        // Partly off the right edge: scroll right by the hidden part plus the trailing pad.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 340.0, 420.0, 8.0, 8.0),
            54.0
        );
        // Starts under the leading pad: scroll left until it clears the 8px leading pad.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, 20.0, 110.0, 8.0, 8.0),
            -4.0
        );
        // Scrolled past on the left: scroll back left by the hidden part plus the leading pad.
        assert_eq!(
            active_tab_scroll_delta(16.0, 374.0, -20.0, 60.0, 8.0, 8.0),
            -44.0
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
