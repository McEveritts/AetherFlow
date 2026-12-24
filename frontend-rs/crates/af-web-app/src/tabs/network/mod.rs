use super::settings::{
    download_text, draft_value, edit, encode, poll_resource_when, text, DraftCheck, DraftInput,
    DraftSelect, JsonDraft, ResourceFeedback,
};
use crate::state::{
    app, json_rows, owned_resource_reads, run_resource_read, use_api_typed, use_api_typed_when,
    use_api_when, ApiResource, PeerArea, ResourceReads, TabId,
};
use crate::tabs::l10n::{fmt_or_dash, fmt_time, render_text_with_mono_tokens, tt, tt_with};
use crate::tabs::l10n::{ConfirmDialog, DataGrid, EmptyState, Modal, TabPanel};
use af_models::api_network::{
    IngressConfigList, NetworkCheck, NetworkDiagnostics as DiagnosticsReport, NetworkStatus,
    OutlineStatus, TailscaleNode, TailscaleState, TailscaleStatus, WireGuardStatus,
};
use af_web_core::{api::ApiClient, draft::FormDraft, models::HardwareReport};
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

fn tailscale_state_v2_meta(state: &TailscaleState) -> (&'static str, &'static str) {
    match state {
        TailscaleState::Running => ("Running", "ok"),
        TailscaleState::NeedsLogin => ("Needs login", "warn"),
        TailscaleState::NeedsApproval => ("Needs approval", "warn"),
        TailscaleState::Stopped => ("Stopped", "idle"),
        TailscaleState::Error => ("Error", "bad"),
        TailscaleState::NotInstalled => ("Not installed", "idle"),
        TailscaleState::Other(_) => ("Unknown", "idle"),
    }
}

fn tailscale_self_parts(ts: &TailscaleStatus) -> Vec<String> {
    let Some(node) = &ts.self_node else {
        return Vec::new();
    };
    [
        tailscale_self_short_name(node),
        tailscale_self_primary_ip(node),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect()
}

fn pending_routes_key(count: usize) -> &'static str {
    if count == 1 {
        "1 route awaiting approval"
    } else {
        "{n} routes awaiting approval"
    }
}

fn tailscale_warning_count(ts: &TailscaleStatus, now_ms: f64) -> usize {
    let expiry = usize::from(
        tailscale_key_expiry_status(ts.self_node.as_ref(), now_ms)
            .is_some_and(|status| status.is_warn),
    );
    let state_warn = usize::from(matches!(
        ts.state,
        TailscaleState::NeedsLogin | TailscaleState::NeedsApproval | TailscaleState::Error
    ));
    tailscale_pending_routes(ts).len() + expiry + state_warn
}

fn diagnostic_check_meta(check: &NetworkCheck) -> (&'static str, &'static str) {
    match check.ok {
        Some(true) => return ("ok", "Passed"),
        Some(false) => return ("bad", "Failed"),
        None => {}
    }
    let detail = check.detail.to_ascii_lowercase();
    if detail.contains("awaiting approval") || detail.contains("pending") {
        return ("warn", "Pending");
    }
    if detail.contains("warning") || detail.contains("unavailable") || detail.contains("expired") {
        return ("warn", "Warning");
    }
    ("idle", "Info")
}

/// Which providers the server has. `None` for each until it has answered.
fn provider_availability(status: &Option<NetworkStatus>) -> (Option<bool>, Option<bool>) {
    status.as_ref().map_or((None, None), |status| {
        (status.wireguard_available, status.tailscale_available)
    })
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

fn render_lede(context: crate::state::AppContext, status: &Option<NetworkStatus>) -> AnyView {
    let Some(status) = status else {
        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
    };
    let mut items: Vec<AnyView> = Vec::new();
    let os = status.platform.trim();
    if !os.is_empty() {
        let os = os.to_string();
        items.push(view! { <span>{os}</span> }.into_any());
    }
    match status.runner_available {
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
        None => items.push(
            view! {
                <span class="af-v2-status" data-tone="idle">
                    <span class="af-v2-dot" data-tone="idle" aria-hidden="true"></span>
                    <span>{tt(context, "Runner status unknown")}</span>
                </span>
            }
            .into_any(),
        ),
    }
    let updated = fmt_time(context, &status.checked_at);
    if !updated.trim().is_empty() {
        let label = tt_with(context, "Updated {time}", &[("time", updated.trim())]);
        items.push(view! { <span>{label}</span> }.into_any());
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
    let status: StatusResource = use_api_typed_when(
        can_read_network,
        Signal::stored("/api/v1/admin/network/status".to_string()),
    );
    let configs = use_api_typed_when::<Option<IngressConfigList>>(
        can_read_network,
        Signal::stored("/api/v1/admin/ingress/configs".to_string()),
    );
    let outline = use_api_typed_when::<Option<OutlineStatus>>(
        can_read_outline,
        Signal::stored("/api/v1/admin/network/outline/status".to_string()),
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
            let (wg_avail, ts_avail) = status.data.with_untracked(provider_availability);
            let status_ready = status.data.with_untracked(Option::is_some);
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
                let (wg_avail, ts_avail) = status.data.with_untracked(provider_availability);
                active.set(default_network_tab(wg_avail, ts_avail).to_string());
                if status.data.with_untracked(Option::is_none) {
                    initial_tab_settled.set(false);
                }
            }
        }
    });

    Effect::new(move |_| {
        let ready = status.data.with(Option::is_some);
        if !ready || initial_tab_settled.get_untracked() {
            return;
        }
        initial_tab_settled.set(true);
        if active.get_untracked() != "wireguard" {
            return;
        }
        let (wg_avail, ts_avail) = status.data.with(provider_availability);
        let preferred = default_network_tab(wg_avail, ts_avail);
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

    let runner_unavailable = Memo::new(move |_| status.data.with(is_runner_unavailable));
    let vpn_summary_ready = Memo::new(move |_| {
        can_read_network.get() && !runner_unavailable.get() && status.data.with(Option::is_some)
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
            let peers = with_wireguard(status, |wg| wg.peers.len());
            counts.push(("wireguard".to_string(), TabCount::neutral(peers)));
            let ts_warnings = with_tailscale(status, |ts| tailscale_warning_count(ts, now_ms()));
            if ts_warnings > 0 {
                counts.push(("tailscale".to_string(), TabCount::warn(ts_warnings)));
            }
        }
        if !context.is_remote()
            && can_read_outline.get()
            && !runner_unavailable.get()
            && outline.error.with(Option::is_none)
        {
            if let Some(n) = outline
                .data
                .with(|outline| outline.as_ref().and_then(|outline| outline.key_count))
            {
                counts.push(("outline".to_string(), TabCount::neutral(n)));
            }
        }
        if can_read_network.get() {
            let public = configs.data.with(|list| {
                list.as_ref().map(|list| {
                    list.configs
                        .iter()
                        .filter(|config| config.external_access_enabled)
                        .count()
                })
            });
            if let Some(public) = public {
                counts.push(("access".to_string(), TabCount::neutral(public)));
            }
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
                            title=move || status.data.with(|status| {
                                status
                                    .as_ref()
                                    .map(|status| status.checked_at.clone())
                                    .unwrap_or_default()
                            })
                        >
                            {move || status.data.with(|status| render_lede(context, status))}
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
                                    let message = status
                                        .data
                                        .with(|status| {
                                            status
                                                .as_ref()
                                                .map(runner_unavailable_message)
                                                .filter(|message| !message.is_empty())
                                                .map(str::to_string)
                                        })
                                        .unwrap_or_else(|| {
                                            tt(context, "Privileged VPN runner is unavailable.")
                                        });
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
                            let (label, tone, meta) = with_wireguard(status, |wg| {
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
                            let (value_text, sub_text) = with_wireguard(status, |wg| {
                                let now = now_ms();
                                let peers = &wg.peers;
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
                                        .filter_map(|p| age_secs(&p.latest_handshake, now))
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
                            let (label, tone, meta, expiry_alert) = with_tailscale(status, |ts| {
                                let (label, tone) = tailscale_state_v2_meta(&ts.state);
                                let meta = tailscale_self_parts(ts).join(" · ");
                                let alert = tailscale_key_expiry_status(ts.self_node.as_ref(), now_ms())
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
                            let (value_text, meta, pending_alert) = with_tailscale(status, |ts| {
                                let total = ts.peers.len();
                                let online = ts.peers.iter().filter(|peer| peer.online).count();
                                let value = tt_with(
                                    context,
                                    "{online} of {total} online",
                                    &[
                                        ("online", &online.to_string()),
                                        ("total", &total.to_string()),
                                    ],
                                );
                                let target = resolve_exit_node_label(ts);
                                let routing = if target.is_empty() {
                                    tt(context, "Direct routing")
                                } else {
                                    tt_with(context, "Exit node: {target}", &[("target", &target)])
                                };
                                let mut parts = vec![routing];
                                if ts.advertise_exit_node {
                                    parts.push(tt(context, "Offers exit node"));
                                }
                                let pending = tailscale_pending_routes(ts).len();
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
                                let Some((label, tone, parts)) = outline.data.with(|outline| {
                                    let outline = outline.as_ref()?;
                                    let state = classify_outline_status(outline);
                                    let (label, tone_cls) = outline_state_meta(state);
                                    let tone = v2_tone_from_badge_class(tone_cls);
                                    if state == OutlineState::NotInstalled {
                                        let hint = tt(context, "Available in Marketplace");
                                        return Some((label, tone, vec![hint]));
                                    }
                                    let mut parts = Vec::new();
                                    if let Some(count) = outline.key_count {
                                        let key = outline_key_count_key(count);
                                        parts.push(if count == 1 {
                                            tt(context, key)
                                        } else {
                                            tt_with(context, key, &[("n", &count.to_string())])
                                        });
                                    }
                                    if let Some(bytes) = outline.transfer_30d_bytes {
                                        parts.push(tt_with(
                                            context,
                                            "{bytes} / 30 d",
                                            &[(
                                                "bytes",
                                                &fmt_decimal_bytes(context, bytes as f64),
                                            )],
                                        ));
                                    }
                                    Some((label, tone, parts))
                                }) else {
                                    return view! {
                                        <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                                    }
                                    .into_any();
                                };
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
                            let texts = configs.data.with(|list| {
                                let rows = &list.as_ref().filter(|_| can_read_network.get())?.configs;
                                let total = rows.len();
                                let public =
                                    rows.iter().filter(|row| row.external_access_enabled).count();
                                let tls = rows.iter().filter(|row| row.tls_enabled).count();
                                Some((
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
                                ))
                            });
                            let Some((value_text, sub_text)) = texts else {
                                return view! {
                                    <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                                }
                                .into_any();
                            };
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
fn runner_availability(status: &Option<NetworkStatus>) -> Option<bool> {
    status.as_ref()?.runner_available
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
fn NetworkDiagnostics(status: StatusResource) -> impl IntoView {
    let context = app();
    let hardware = crate::tabs::contracts::grid_resource(use_api_typed::<HardwareReport>(
        Signal::stored("/api/v1/auth/system/hardware".to_string()),
    ));
    let provider = RwSignal::new("wireguard".to_string());
    let diagnostics = ApiResource {
        data: RwSignal::new(None::<DiagnosticsReport>),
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
            diagnostics.data.set(None);
            diagnostics.error.set(None);
            diagnostics.loading.set(false);
            if diagnostics.revision.get_untracked() != 0 {
                diagnostics.revision.set(0);
                return;
            }
        }
        let can_read_network = context.can_read_area(crate::state::PeerArea::Network);
        let available = status.data.with(runner_availability);
        let requested = diagnostics.revision.get();
        let provider = provider.get();
        generation.update(|ticket| *ticket += 1);
        let ticket = generation.get_untracked();
        if !can_read_network || !diagnostics_allowed(available, requested) {
            reads.with_value(ResourceReads::cancel);
            diagnostics.loading.set(false);
            diagnostics.error.set(None);
            if !can_read_network {
                diagnostics.data.set(None);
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
            let Some(result) = run_resource_read(job, ApiClient.get_typed(&path)).await else {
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
                    diagnostics.data.set(Some(data));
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
        hardware
            .data
            .with(|report| report["network"].as_array().cloned().unwrap_or_default())
    });
    let checks = Signal::derive(move || {
        diagnostics.data.with(|report| {
            report
                .as_ref()
                .map(|report| report.checks.clone())
                .unwrap_or_default()
        })
    });
    let logs = Memo::new(move |_| {
        diagnostics.data.with(|report| {
            report
                .as_ref()
                .map(|report| report.logs.clone())
                .unwrap_or_default()
        })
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
                            let runner_available = status.data.with(runner_availability);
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
                                        let name = fmt_or_dash(&check.name);
                                        let detail = check.detail.trim();
                                        let detail_display = if detail.is_empty() {
                                            String::new()
                                        } else {
                                            fmt_time(context, detail)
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

            <Show when=move || logs.with(|logs| !logs.trim().is_empty())>
                <section class="af-v2-section min-w-0 max-w-full">
                    <div class="af-v2-panel af-net-log-panel">
                        <details class="af-v2-disclosure af-net-log-details">
                            <summary class="af-disclosure">
                                <Icon name=IconName::ChevronRight class="af-v2-disclosure-chevron" />
                                <span>{move || tt(context, "Daemon log")}</span>
                            </summary>
                            <pre class="af-code af-v2-scroll af-net-log-pre">
                                {move || logs.get()}
                            </pre>
                        </details>
                    </div>
                </section>
            </Show>

            <p class="af-net-diag-footnote">
                {move || {
                    with_wireguard(status, |wg| {
                        let port = wg.listen_port.trim();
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
    use af_models::api_network::WireGuardPeer;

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
        let peer = WireGuardPeer {
            allowed_ips: "10.0.0.2/32".into(),
            ..Default::default()
        };
        let server = WireGuardStatus {
            public_key: "server-key".into(),
            ..Default::default()
        };
        let sent = json!({"tunnel":"full_ipv4","client_endpoint":"vpn.example.com:51820","dns":"1.1.1.1","keepalive":"25"});
        let config = client_config(&sent, &peer, "client-private", &server).unwrap();
        assert!(config.contains("Address = 10.0.0.2/32"));
        assert!(config.contains("AllowedIPs = 0.0.0.0/0"));
        assert!(!config.contains("::/0"));
        assert!(client_config(&sent, &peer, "", &server).is_err());
        assert!(
            client_config(&sent, &peer, "client-private", &WireGuardStatus::default()).is_err()
        );
        let split = json!({"tunnel":"split","split":"","client_endpoint":"vpn.example.com:51820"});
        assert!(client_config(&split, &peer, "client-private", &server).is_err());
    }

    fn status(value: serde_json::Value) -> NetworkStatus {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn wireguard_without_a_configuration_is_not_shown_as_unknown() {
        for (state, label) in [
            ("unconfigured", "Not configured"),
            ("running", "Running"),
            ("a-state-of-a-newer-server", "Unknown"),
        ] {
            let status = status(json!({"wireguard":{"state":state}}));
            assert_eq!(wireguard_state_v2_meta(&status.wireguard.state).0, label);
        }
    }

    #[test]
    fn a_provider_error_is_shown_unless_it_is_why_the_runner_is_down() {
        let mut status = status(json!({
            "runner_available":false,
            "wireguard":{"error":"The runner is down."},
            "tailscale":{"error":"The runner is down."}
        }));
        assert_eq!(runner_unavailable_message(&status), "The runner is down.");
        assert!(!has_own_error(&status, &status.tailscale.error));
        status.runner_available = Some(true);
        assert!(has_own_error(&status, &status.tailscale.error));
        assert!(!has_own_error(&status, &None));
    }

    #[test]
    fn routes_count_as_pending_only_if_the_server_says_what_was_approved() {
        let mut ts = status(json!({"tailscale":{
            "state":"running",
            "advertised_routes":["10.0.0.0/24","10.1.0.0/24"],
            "approved_routes":["10.0.0.0/24"]
        }}))
        .tailscale;
        assert_eq!(tailscale_pending_routes(&ts), ["10.1.0.0/24"]);
        assert_eq!(tailscale_warning_count(&ts, 0.0), 1);
        ts.approved_routes = None;
        assert_eq!(subnet_route_approvals(&ts), None);
        assert_eq!(tailscale_warning_count(&ts, 0.0), 0);
        ts.state = TailscaleState::NeedsLogin;
        assert_eq!(tailscale_warning_count(&ts, 0.0), 1);
    }

    #[test]
    fn a_diagnostic_check_without_a_result_is_judged_by_its_text() {
        for (check, label) in [
            (
                json!({"name":"Service","detail":"pending","ok":true}),
                "Passed",
            ),
            (json!({"name":"Service","detail":"","ok":false}), "Failed"),
            (
                json!({"name":"Route","detail":"Awaiting approval"}),
                "Pending",
            ),
            (json!({"name":"Key","detail":"Expired"}), "Warning"),
            (json!({"name":"Address","detail":"10.66.66.1/24"}), "Info"),
        ] {
            let check: NetworkCheck = serde_json::from_value(check).unwrap();
            assert_eq!(diagnostic_check_meta(&check).1, label, "{}", check.name);
        }
    }

    #[test]
    fn the_age_of_a_handshake_is_read_from_seconds_and_dates() {
        let now = 1_700_000_100_000.0;
        assert_eq!(age_secs("1700000000", now), Some(100.0));
        assert_eq!(age_secs("2023-11-14T22:13:20Z", now), Some(100.0));
        for never in ["", "0", "0001-01-01T00:00:00Z", "soon"] {
            assert_eq!(age_secs(never, now), None, "{never}");
        }
    }

    #[test]
    fn traffic_is_summed_only_from_counters_that_were_sent() {
        let peer = |rx: &str| WireGuardPeer {
            transfer_rx: rx.into(),
            ..Default::default()
        };
        assert_eq!(wg_total_traffic_bytes(&[]), None);
        assert_eq!(wg_total_traffic_bytes(&[peer("")]), None);
        assert_eq!(
            wg_total_traffic_bytes(&[peer("5"), peer(""), peer("7")]),
            Some((12.0, 0.0))
        );
    }
}
