use super::*;
use crate::tabs::l10n::ActionMenu;
use crate::tabs::settings::{next_setting_id, SettingRow};
use af_web_ui::{DataGrid, GridCountLabel, Icon, IconName};

const TAILSCALE_ADMIN_MACHINES_URL: &str = "https://login.tailscale.com/admin/machines";

pub(super) fn tailscale_logout_message(value: &Value) -> &str {
    value["message"]
        .as_str()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .unwrap_or("Logged out from Tailscale.")
}

/// Extracts trimmed, non-empty, deduplicated Tailscale health warnings from
/// either the list format used by current runners or the single-string format
/// from older ones, preserving first-seen order.
pub(super) fn tailscale_health_lines(health: &Value) -> Vec<String> {
    match health {
        Value::String(message) => {
            let trimmed = message.trim();
            if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed.to_string()]
            }
        }
        Value::Array(messages) => {
            let mut seen = std::collections::HashSet::new();
            let mut lines = Vec::new();
            for message in messages
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty())
            {
                if seen.insert(message) {
                    lines.push(message.to_string());
                }
            }
            lines
        }
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TailscalePrimaryAction {
    Connect,
    Disconnect,
    Reauthenticate,
}

impl TailscalePrimaryAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Connect => "Connect",
            Self::Disconnect => "Disconnect",
            Self::Reauthenticate => "Reauthenticate",
        }
    }
}

pub(super) fn tailscale_primary_action(state: &str) -> TailscalePrimaryAction {
    match state.trim() {
        "running" => TailscalePrimaryAction::Disconnect,
        "needs_approval" => TailscalePrimaryAction::Reauthenticate,
        _ => TailscalePrimaryAction::Connect,
    }
}

pub(super) fn tailscale_head_chip(status: &Value) -> (&'static str, Option<&'static str>) {
    if status["runner_available"].as_bool() == Some(false) {
        return ("Unavailable", None);
    }
    match text(&status["tailscale"], "state").trim() {
        "running" => ("Running", Some("ok")),
        "needs_login" => ("Needs login", Some("warn")),
        "needs_approval" => ("Needs approval", Some("warn")),
        "stopped" => ("Stopped", None),
        "error" => ("Error", Some("bad")),
        "not_installed" => ("Not installed", None),
        _ => ("Unknown", None),
    }
}

pub(super) fn tailscale_self_short_name(self_node: &Value) -> String {
    let dns = short_dns_label(&text(self_node, "dns_name"));
    if !dns.is_empty() {
        return dns;
    }
    text(self_node, "hostname").trim().to_string()
}

pub(super) fn tailscale_self_primary_ip(self_node: &Value) -> String {
    let single = text(self_node, "tailscale_ip");
    if !single.trim().is_empty() {
        return single.trim().to_string();
    }
    self_node["tailscale_ips"]
        .as_array()
        .and_then(|ips| ips.iter().find_map(Value::as_str))
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

pub(super) fn tailscale_pending_routes(ts: &Value) -> Vec<String> {
    subnet_route_approvals(ts)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(route, approved)| (!approved).then_some(route))
        .collect()
}

pub(super) fn tailscale_unclaimed_health_lines(
    ts: &Value,
    has_key_expiry_warning: bool,
) -> Vec<String> {
    let pending = tailscale_pending_routes(ts);
    let pending_lower: Vec<String> = pending
        .iter()
        .map(|route| route.to_ascii_lowercase())
        .collect();
    tailscale_health_lines(&ts["health"])
        .into_iter()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            if !pending_lower.is_empty() {
                let mentions_approval =
                    lower.contains("awaiting approval") || lower.contains("waiting for approval");
                if mentions_approval
                    && pending_lower
                        .iter()
                        .any(|route| lower.contains(route.as_str()))
                {
                    return false;
                }
            }
            if has_key_expiry_warning {
                let mentions_key_expiry = lower.contains("key expires")
                    || lower.contains("key has expired")
                    || lower.contains("key expired");
                if mentions_key_expiry {
                    return false;
                }
            }
            true
        })
        .collect()
}

pub(super) fn tailscale_routing_summary(context: crate::state::AppContext, ts: &Value) -> String {
    let exit_node = text(ts, "exit_node");
    let target = resolve_exit_node_label(ts, &exit_node);
    let base = if target.is_empty() {
        tt(context, "Direct routing")
    } else {
        tt_with(context, "Exit node: {target}", &[("target", &target)])
    };
    if ts["advertise_exit_node"].as_bool() == Some(true) {
        tt_with(
            context,
            "{routing} · Offers exit node",
            &[("routing", &base)],
        )
    } else {
        base
    }
}

pub(super) fn should_show_tailscale_error(status: &Value) -> bool {
    let err = text(&status["tailscale"], "error");
    let runner_down = status["runner_available"].as_bool() == Some(false);
    let runner_err = runner_unavailable_message(status);
    !err.trim().is_empty() && (!runner_down || err.trim() != runner_err.trim())
}

pub(super) fn tailscale_self_ips(self_node: &Value) -> String {
    let from_array: Vec<&str> = self_node["tailscale_ips"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|ip| !ip.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !from_array.is_empty() {
        return from_array.join(", ");
    }
    text(self_node, "tailscale_ip").trim().to_string()
}

/// Returns deduplicated per-route approval pairs ONLY when `approved_routes`
/// is present as an array on the Tailscale status object (older runners omit
/// the key).
pub(super) fn subnet_route_approvals(ts: &Value) -> Option<Vec<(String, bool)>> {
    let approved_arr = ts.get("approved_routes")?.as_array()?;
    let approved: Vec<String> = approved_arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let advertised = ts["advertised_routes"].as_array()?;
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for route in advertised
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|route| !route.is_empty())
    {
        let key = route.to_ascii_lowercase();
        if seen.insert(key.clone()) {
            let is_approved = approved.iter().any(|entry| entry == &key);
            rows.push((route.to_string(), is_approved));
        }
    }
    Some(rows)
}

pub(super) fn peer_node_name(peer: &Value) -> String {
    let hostname = text(peer, "hostname");
    let hostname = hostname.trim();
    if !hostname.is_empty() {
        return hostname.to_string();
    }
    short_dns_label(&text(peer, "dns_name"))
}

pub(super) const EXIT_NODE_OTHER_VALUE: &str = "__other__";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum ExitNodeOptionLabel {
    Direct,
    Peer { hostname: String, ip: String },
    Custom(String),
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ExitNodeOption {
    pub value: String,
    pub label: ExitNodeOptionLabel,
}

impl ExitNodeOption {
    fn render_label(&self, context: crate::state::AppContext) -> String {
        match &self.label {
            ExitNodeOptionLabel::Direct => tt(context, "None (direct routing)"),
            ExitNodeOptionLabel::Peer { hostname, ip } => {
                if hostname.is_empty() || hostname == ip {
                    ip.clone()
                } else {
                    format!("{hostname} · {ip}")
                }
            }
            ExitNodeOptionLabel::Custom(value) => {
                tt_with(context, "Custom: {value}", &[("value", value)])
            }
            ExitNodeOptionLabel::Other => tt(context, "Other…"),
        }
    }
}

/// Builds the exit-node `<select>` options in priority order:
/// 1. `"None (direct routing)"`
/// 2. Eligible peers (`exit_node_option == true`, online first, sorted by name)
/// 3. `"Custom: {saved}"` when the saved baseline is non-empty and not listed
/// 4. `"Other…"` to reveal the free-text exit-node input
pub(super) fn build_exit_node_options(
    peers: &[Value],
    saved_baseline: &str,
) -> Vec<ExitNodeOption> {
    let mut options = vec![ExitNodeOption {
        value: String::new(),
        label: ExitNodeOptionLabel::Direct,
    }];
    let mut candidates: Vec<&Value> = peers
        .iter()
        .filter(|peer| peer["exit_node_option"].as_bool() == Some(true))
        .collect();
    candidates.sort_by(|a, b| {
        let a_online = a["online"].as_bool().unwrap_or(false);
        let b_online = b["online"].as_bool().unwrap_or(false);
        b_online
            .cmp(&a_online)
            .then_with(|| {
                peer_node_name(a)
                    .to_ascii_lowercase()
                    .cmp(&peer_node_name(b).to_ascii_lowercase())
            })
            .then_with(|| text(a, "tailscale_ip").cmp(&text(b, "tailscale_ip")))
    });
    for peer in candidates {
        let ip = text(peer, "tailscale_ip").trim().to_string();
        if ip.is_empty() || ip == EXIT_NODE_OTHER_VALUE || options.iter().any(|opt| opt.value == ip)
        {
            continue;
        }
        let hostname = peer_node_name(peer);
        options.push(ExitNodeOption {
            value: ip.clone(),
            label: ExitNodeOptionLabel::Peer { hostname, ip },
        });
    }
    let saved_trimmed = saved_baseline.trim();
    if !saved_trimmed.is_empty()
        && saved_trimmed != EXIT_NODE_OTHER_VALUE
        && !options.iter().any(|opt| opt.value == saved_trimmed)
    {
        options.push(ExitNodeOption {
            value: saved_trimmed.to_string(),
            label: ExitNodeOptionLabel::Custom(saved_trimmed.to_string()),
        });
    }
    options.push(ExitNodeOption {
        value: EXIT_NODE_OTHER_VALUE.to_string(),
        label: ExitNodeOptionLabel::Other,
    });
    options
}

pub(super) fn exit_node_select_value(
    options: &[ExitNodeOption],
    draft_exit_node: &str,
    other_mode: bool,
) -> String {
    if other_mode {
        return EXIT_NODE_OTHER_VALUE.to_string();
    }
    let trimmed = draft_exit_node.trim();
    if options
        .iter()
        .any(|opt| opt.value != EXIT_NODE_OTHER_VALUE && opt.value == trimmed)
    {
        trimmed.to_string()
    } else {
        EXIT_NODE_OTHER_VALUE.to_string()
    }
}

/// Mirrors the runner's exit-node IP check (`af-runner/src/network.rs`):
/// empty clears the exit node for direct routing; any non-empty value must
/// parse as a valid IPv4 or IPv6 address (`std::net::IpAddr`).
pub(super) fn validate_exit_node_input(raw: &str) -> Result<(), &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.parse::<std::net::IpAddr>().is_ok() {
        Ok(())
    } else {
        Err("Exit node must be a Tailscale IP address")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum PeerStatus {
    Online,
    Offline,
    OfflineWithAge(f64),
    KeyExpired,
}

pub(super) fn peer_status(peer: &Value, now_ms: f64) -> PeerStatus {
    if peer["key_expired"].as_bool() == Some(true) {
        return PeerStatus::KeyExpired;
    }
    if peer["online"].as_bool() == Some(true) {
        return PeerStatus::Online;
    }
    match age_secs(&peer["last_seen"], now_ms) {
        Some(secs) => PeerStatus::OfflineWithAge(secs),
        None => PeerStatus::Offline,
    }
}

pub(super) fn peer_status_v2_tone(status: &PeerStatus) -> &'static str {
    match status {
        PeerStatus::Online => "ok",
        PeerStatus::Offline | PeerStatus::OfflineWithAge(_) => "idle",
        PeerStatus::KeyExpired => "bad",
    }
}

pub(super) fn tailscale_peer_device_icon(peer: &Value) -> &'static str {
    let name = peer_node_name(peer).to_ascii_lowercase();
    let os = text(peer, "os").trim().to_ascii_lowercase();
    if name.contains("phone")
        || name.contains("iphone")
        || name.contains("mobile")
        || name.contains("pixel")
        || name.contains("android")
        || matches!(os.as_str(), "ios" | "android")
    {
        "smartphone"
    } else if name.contains("laptop")
        || name.contains("macbook")
        || name.contains("notebook")
        || name.contains("thinkpad")
        || matches!(os.as_str(), "macos" | "darwin")
    {
        "laptop"
    } else if name.contains("desktop")
        || name.contains("workstation")
        || name.ends_with("-pc")
        || os == "windows"
    {
        "monitor"
    } else if name.contains("archive")
        || name.contains("backup")
        || name.contains("nas")
        || name.contains("storage")
    {
        "hard-drive"
    } else {
        "server"
    }
}

/// Stable identity for a Tailnet devices row: the node's id, falling back to its
/// public key or name. Never its position, which changes as polls re-sort.
pub(super) fn tailscale_peer_row_key(peer: &Value) -> String {
    ["id", "public_key", "dns_name"]
        .into_iter()
        .map(|field| text(peer, field).trim().to_string())
        .chain([peer_node_name(peer), text(peer, "tailscale_ip")])
        .find(|key| !key.is_empty())
        .unwrap_or_default()
}

fn format_peer_status(context: crate::state::AppContext, status: &PeerStatus) -> String {
    match status {
        PeerStatus::Online => tt(context, "Online"),
        PeerStatus::Offline => tt(context, "Offline"),
        PeerStatus::OfflineWithAge(secs) => tt_with(
            context,
            "Offline · {age}",
            &[("age", &relative_age(context, *secs))],
        ),
        PeerStatus::KeyExpired => tt(context, "Key expired"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PeerConnection {
    Direct,
    Relay(String),
    RelayUnknown,
    None,
}

pub(super) fn peer_connection(peer: &Value) -> PeerConnection {
    let conn = text(peer, "connection");
    let relay = text(peer, "relay");
    let relay = relay.trim();
    match conn.trim().to_ascii_lowercase().as_str() {
        "direct" => PeerConnection::Direct,
        "relay" => {
            if relay.is_empty() {
                PeerConnection::RelayUnknown
            } else {
                PeerConnection::Relay(relay.to_string())
            }
        }
        _ => PeerConnection::None,
    }
}

fn format_peer_connection(context: crate::state::AppContext, conn: PeerConnection) -> String {
    match conn {
        PeerConnection::Direct => tt(context, "Direct"),
        PeerConnection::Relay(region) => tt_with(context, "Relay ({relay})", &[("relay", &region)]),
        PeerConnection::RelayUnknown => tt(context, "Relay"),
        PeerConnection::None => String::new(),
    }
}

pub(super) fn peer_exit_node_label(peer: &Value) -> &'static str {
    if peer["exit_node"].as_bool() == Some(true) {
        "In use"
    } else if peer["exit_node_option"].as_bool() == Some(true) {
        "Available"
    } else {
        ""
    }
}

pub(super) fn sort_tailscale_peers(peers: &mut [Value]) {
    peers.sort_by(|a, b| {
        let a_online = a["online"].as_bool().unwrap_or(false);
        let b_online = b["online"].as_bool().unwrap_or(false);
        b_online
            .cmp(&a_online)
            .then_with(|| {
                peer_node_name(a)
                    .to_ascii_lowercase()
                    .cmp(&peer_node_name(b).to_ascii_lowercase())
            })
            .then_with(|| text(a, "tailscale_ip").cmp(&text(b, "tailscale_ip")))
    });
}

#[component]
pub(super) fn TailscaleSettings(status: ApiResource) -> impl IntoView {
    let context = app();
    let routes = RwSignal::new(FormDraft::new(json!({"routes":""})));
    let draft = RwSignal::new(FormDraft::new(
        json!({"accept_routes":false,"advertise_exit_node":false,"exit_node":"","exit_node_allow_lan_access":false}),
    ));
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let auth_url = RwSignal::new(String::new());
    let down = RwSignal::new(false);
    let logout = RwSignal::new(false);
    let logout_error = RwSignal::new(None::<String>);
    let other_mode = RwSignal::new(false);
    let exit_node_error = RwSignal::new(None::<&'static str>);
    let lan_title_id = next_setting_id("ts-lan-access-title");
    let routes_input_id = next_setting_id("ts-advertised-routes");
    let routes_input_for = routes_input_id.clone();
    let routes_input_ref = NodeRef::<leptos::html::Input>::new();
    let exit_select_id = next_setting_id("ts-exit-node");
    let exit_select_ref = NodeRef::<leptos::html::Select>::new();
    let exit_input_id = StoredValue::new(next_setting_id("ts-exit-node-ip"));
    let exit_error_id = StoredValue::new(next_setting_id("ts-exit-node-error"));
    let focus_routes_input = move || {
        if let Some(el) = routes_input_ref.get_untracked() {
            let _ = el.focus();
        }
    };
    let focus_exit_select = move || {
        if let Some(el) = exit_select_ref.get_untracked() {
            let _ = el.focus();
        }
    };
    let runner_unavailable = Memo::new(move |_| {
        status
            .data
            .with(|v| v["runner_available"].as_bool() == Some(false))
    });
    let write_block_title = Signal::derive(move || {
        if let Some(reason) = context.area_block_reason(crate::state::PeerArea::Network, true) {
            reason
        } else if runner_unavailable.get() {
            tt(context, "Privileged VPN runner is unavailable.")
        } else {
            String::new()
        }
    });
    let write_blocked = Signal::derive(move || {
        runner_unavailable.get() || !context.can_write_area(crate::state::PeerArea::Network)
    });

    Effect::new(move |_| {
        let value = status.data.get()["tailscale"].clone();
        if value.is_object() {
            let advertised = value["advertised_routes"]
                .as_array()
                .map(|v| {
                    v.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            routes.update(|d| d.apply_server_refresh(json!({"routes":advertised})));
            draft.update(|d| {
                d.apply_server_refresh(json!({
                    "accept_routes": value["accept_routes"].as_bool().unwrap_or(false),
                    "advertise_exit_node": value["advertise_exit_node"].as_bool().unwrap_or(false),
                    "exit_node": text(&value, "exit_node"),
                    "exit_node_allow_lan_access": value["exit_node_allow_lan_access"].as_bool().unwrap_or(false)
                }))
            });
            if value["state"] == "running" {
                auth_url.set(String::new());
            } else if safe_login_url(&text(&value, "auth_url")) {
                auth_url.set(text(&value, "auth_url"));
            }
        }
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Network);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        auth_url.set(String::new());
        down.set(false);
        logout.set(false);
        logout_error.set(None);
        routes.update(FormDraft::reset);
        draft.update(FormDraft::reset);
        other_mode.set(false);
        exit_node_error.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Network) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            down.set(false);
            logout.set(false);
        }
    });

    let connect = move |reauth: bool| {
        if busy.get_untracked()
            || runner_unavailable.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Network,
            true,
            true,
            action_ticket,
            ticket,
        );
        busy.set(true);
        auth_url.set(String::new());
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    "/api/v1/admin/network/tailscale/connect",
                    Some(&json!({"reauth":reauth})),
                )
                .await;
            if auth_url.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    let url = text(&value, "auth_url");
                    if safe_login_url(&url) {
                        auth_url.set(url);
                    } else if !url.is_empty() {
                        context.toast(
                            tt(
                                context,
                                "The server returned an untrusted Tailscale login URL",
                            ),
                            true,
                        );
                    }
                    status.refresh();
                    context.toast(
                        tt(
                            context,
                            value["message"]
                                .as_str()
                                .filter(|message| !message.trim().is_empty())
                                .unwrap_or("Tailscale connection requested"),
                        ),
                        false,
                    );
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };

    let save_routes = Callback::new(move |origin: Option<web_sys::Element>| {
        if busy.get_untracked()
            || runner_unavailable.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        let sent = draft_value(routes);
        let values = text(&sent, "routes")
            .split([',', '\n'])
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>();
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Network,
            true,
            true,
            action_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    "/api/v1/admin/network/tailscale/routes",
                    Some(&json!({"routes":values})),
                )
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    let saved = value["routes"]
                        .as_array()
                        .map(|v| {
                            v.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_else(|| text(&sent, "routes"));
                    if routes.with_untracked(|d| d.value().ok().as_ref() == Some(&sent))
                        && save_may_move_focus(origin.as_ref())
                    {
                        focus_routes_input();
                    }
                    routes.update(|d| {
                        let _ = d.acknowledge_saved(&sent, json!({"routes":saved}));
                    });
                    status.refresh();
                    context.toast(
                        tt(
                            context,
                            "Advertised routes saved; approve them in the tailnet console",
                        ),
                        false,
                    );
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    });

    let save_settings = Callback::new(move |origin: Option<web_sys::Element>| {
        if busy.get_untracked()
            || runner_unavailable.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        let sent = draft_value(draft);
        let mut payload = sent.clone();
        let trimmed_exit_node = text(&sent, "exit_node").trim().to_string();
        if let Err(err) = validate_exit_node_input(&trimmed_exit_node) {
            exit_node_error.set(Some(err));
            return;
        }
        exit_node_error.set(None);
        payload["exit_node"] = json!(trimmed_exit_node);
        if trimmed_exit_node.is_empty() {
            payload["exit_node_allow_lan_access"] = json!(false);
        }
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Network,
            true,
            true,
            action_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post("/api/v1/admin/network/tailscale/settings", Some(&payload))
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    if draft.with_untracked(|d| d.value().ok().as_ref() == Some(&sent))
                        && save_may_move_focus(origin.as_ref())
                    {
                        focus_exit_select();
                    }
                    draft.update(|d| {
                        let _ = d.acknowledge_saved(&sent, payload.clone());
                    });
                    other_mode.set(false);
                    exit_node_error.set(None);
                    status.refresh();
                    context.toast(tt(context, "Tailscale preferences saved"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    });

    let peer_rows = Memo::new(move |_| {
        let now = now_ms();
        let mut peers = status.data.get()["tailscale"]["peers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        sort_tailscale_peers(&mut peers);
        peers
            .into_iter()
            .map(|mut peer| {
                let node = peer_node_name(&peer);
                let device_icon = tailscale_peer_device_icon(&peer);
                let st_state = peer_status(&peer, now);
                let st = format_peer_status(context, &st_state);
                let st_tone = peer_status_v2_tone(&st_state);
                let conn = format_peer_connection(context, peer_connection(&peer));
                let exit_label = peer_exit_node_label(&peer);
                let exit_display = if exit_label.is_empty() {
                    String::new()
                } else {
                    tt(context, exit_label)
                };
                peer["row_key"] = json!(tailscale_peer_row_key(&peer));
                peer["node_display"] = json!(node);
                peer["device_icon"] = json!(device_icon);
                peer["status_display"] = json!(st);
                peer["status_tone"] = json!(st_tone);
                peer["connection_display"] = json!(conn);
                peer["exit_node_display"] = json!(exit_display);
                peer
            })
            .collect::<Vec<_>>()
    });

    let exit_node_options = Memo::new(move |_| {
        let peers = status.data.get()["tailscale"]["peers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let saved_baseline = draft.with(|d| text(d.baseline(), "exit_node"));
        build_exit_node_options(&peers, &saved_baseline)
    });

    let selected_exit_node_option = Memo::new(move |_| {
        let options = exit_node_options.get();
        let current = text(&draft_value(draft), "exit_node");
        exit_node_select_value(&options, &current, other_mode.get())
    });

    let key_expiry = Memo::new(move |_| {
        if runner_unavailable.get() {
            return None;
        }
        let now = now_ms();
        status
            .data
            .with(|v| tailscale_key_expiry_status(&v["tailscale"]["self"], now))
    });

    let route_approvals = Memo::new(move |_| {
        status
            .data
            .with(|v| subnet_route_approvals(&v["tailscale"]))
    });

    let pending_routes = Memo::new(move |_| {
        if runner_unavailable.get() {
            return Vec::new();
        }
        status
            .data
            .with(|v| tailscale_pending_routes(&v["tailscale"]))
    });

    let extra_health_lines = Memo::new(move |_| {
        if runner_unavailable.get() {
            return Vec::new();
        }
        let has_expiry_warn = key_expiry.with(|info| info.as_ref().is_some_and(|e| e.is_warn));
        status
            .data
            .with(|v| tailscale_unclaimed_health_lines(&v["tailscale"], has_expiry_warn))
    });

    view! {
        <div class="min-w-0 max-w-full">
            <Show when=move || logout_error.get().is_some()>
                <div role="alert" class="af-v2-callout" data-tone="bad">
                    <Icon name=IconName::CircleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || logout_error.get().map(|err| tt(context, &err))}
                        </p>
                    </div>
                </div>
            </Show>

            <Show when=move || status.data.with(should_show_tailscale_error)>
                <div role="alert" class="af-v2-callout" data-tone="bad">
                    <Icon name=IconName::CircleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || status.data.with(|v| tt(context, &text(&v["tailscale"], "error")))}
                        </p>
                    </div>
                </div>
            </Show>

            <Show when=move || !auth_url.get().is_empty()>
                <div class="af-v2-callout" data-tone="info">
                    <Icon name=IconName::ExternalLink />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || tt(context, "Complete Tailscale sign-in")}
                        </p>
                        <p class="af-v2-callout-body">
                            {move || tt(
                                context,
                                "Finish authenticating this node in the Tailscale login page.",
                            )}
                        </p>
                    </div>
                    <div class="af-v2-callout-actions">
                        <a
                            class="af-v2-btn af-v2-btn--xs"
                            href=move || auth_url.get()
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            {move || tt(context, "Continue at login.tailscale.com")}
                        </a>
                    </div>
                </div>
            </Show>

            <Show when=move || !pending_routes.with(Vec::is_empty)>
                {move || {
                    let routes_list = pending_routes.get();
                    if routes_list.is_empty() {
                        return ().into_any();
                    }
                    let count = routes_list.len();
                    let joined = routes_list.join(", ");
                    let node_name = status
                        .data
                        .with(|v| tailscale_self_short_name(&v["tailscale"]["self"]));
                    let title = if count == 1 {
                        tt(context, "1 subnet route is waiting for approval")
                    } else {
                        tt_with(
                            context,
                            "{n} subnet routes are waiting for approval",
                            &[("n", &count.to_string())],
                        )
                    };
                    let desc = if node_name.is_empty() {
                        tt(
                            context,
                            "Approve advertised subnet routes in the Tailscale admin console before tailnet devices can use them.",
                        )
                    } else {
                        tt_with(
                            context,
                            "{node} advertises {routes}. Approve in the Tailscale admin console before tailnet devices can use it.",
                            &[("node", &node_name), ("routes", &joined)],
                        )
                    };
                    let route_label = if count == 1 {
                        tt(context, "Route")
                    } else {
                        tt(context, "Subnet routes")
                    };
                    view! {
                        <div class="af-v2-callout" data-tone="warn">
                            <Icon name=IconName::TriangleAlert />
                            <div class="min-w-0">
                                <p class="af-v2-callout-title">{title}</p>
                                <p class="af-v2-callout-body">{desc}</p>
                                <div class="af-v2-callout-facts">
                                    <div>
                                        <div class="af-v2-fact-label">{route_label}</div>
                                        <div class="af-v2-fact-value af-v2-mono">{joined}</div>
                                    </div>
                                    {(!node_name.is_empty()).then(|| view! {
                                        <div>
                                            <div class="af-v2-fact-label">
                                                {tt(context, "Advertised by")}
                                            </div>
                                            <div class="af-v2-fact-value af-net-fact-text">{node_name}</div>
                                        </div>
                                    })}
                                </div>
                            </div>
                            <div class="af-v2-callout-actions">
                                <a
                                    class="af-v2-btn af-v2-btn--xs"
                                    data-tone="warn"
                                    href=TAILSCALE_ADMIN_MACHINES_URL
                                    target="_blank"
                                    rel="noopener noreferrer"
                                >
                                    {move || tt(context, "Open admin console")}
                                </a>
                            </div>
                        </div>
                    }
                    .into_any()
                }}
            </Show>

            <Show when=move || {
                !runner_unavailable.get()
                    && key_expiry
                        .get()
                        .is_some_and(|info| info.kind == TailscaleKeyExpiryKind::Expired)
            }>
                <div class="af-v2-callout" data-tone="warn">
                    <Icon name=IconName::Clock />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || tt(context, "Tailscale node key has expired")}
                        </p>
                        <p class="af-v2-callout-body">
                            {move || tt(
                                context,
                                "Reauthenticate this node to restore tailnet connectivity.",
                            )}
                        </p>
                    </div>
                    <div class="af-v2-callout-actions">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--xs"
                            data-tone="warn"
                            disabled=move || busy.get() || write_blocked.get()
                            title=move || write_block_title.get()
                            on:click=move |_| connect(true)
                        >
                            {move || tt(context, "Reauthenticate")}
                        </button>
                    </div>
                </div>
            </Show>

            <Show when=move || {
                !runner_unavailable.get()
                    && auth_url.get().is_empty()
                    && status.data.with(|v| {
                        matches!(
                            text(&v["tailscale"], "state").trim(),
                            "needs_login" | "needs_approval"
                        )
                    })
            }>
                {move || {
                    let state = status
                        .data
                        .with(|v| text(&v["tailscale"], "state").trim().to_string());
                    let is_approval = state == "needs_approval";
                    let title = if is_approval {
                        tt(context, "This node is waiting for tailnet approval")
                    } else {
                        tt(context, "Tailscale is logged out")
                    };
                    let desc = if is_approval {
                        tt(
                            context,
                            "Approve this machine in the Tailscale admin console or reauthenticate.",
                        )
                    } else {
                        tt(
                            context,
                            "Connect with Tailscale's interactive login to join your tailnet.",
                        )
                    };
                    let btn_label = if is_approval {
                        tt(context, "Reauthenticate")
                    } else {
                        tt(context, "Connect")
                    };
                    view! {
                        <div class="af-v2-callout" data-tone="warn">
                            <Icon name=IconName::TriangleAlert />
                            <div class="min-w-0">
                                <p class="af-v2-callout-title">{title}</p>
                                <p class="af-v2-callout-body">{desc}</p>
                            </div>
                            <div class="af-v2-callout-actions">
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--xs"
                                    data-tone="warn"
                                    disabled=move || busy.get() || write_blocked.get()
                                    title=move || write_block_title.get()
                                    on:click=move |_| connect(is_approval)
                                >
                                    {btn_label}
                                </button>
                            </div>
                        </div>
                    }
                }}
            </Show>

            <For
                each=move || extra_health_lines.get()
                key=|line| line.clone()
                children=move |line| {
                    let line = StoredValue::new(line);
                    view! {
                        <div class="af-v2-callout" data-tone="warn">
                            <Icon name=IconName::TriangleAlert />
                            <div class="min-w-0">
                                <p class="af-v2-callout-body">
                                    {move || tt(context, &line.get_value())}
                                </p>
                            </div>
                        </div>
                    }
                }
            />

            <section class="af-v2-section min-w-0 max-w-full">
                <div class="af-v2-section-head af-section-head">
                    <h3>{move || tt(context, "Tailscale")}</h3>
                    <Show when=move || {
                        status.data.with(|v| {
                            v["runner_available"].as_bool() == Some(false)
                                || v["tailscale"].is_object()
                        })
                    }>
                        {move || {
                            let (label, tone) = status.data.with(tailscale_head_chip);
                            if let Some(tone_val) = tone {
                                view! {
                                    <span class="af-v2-chip" data-tone=tone_val>
                                        <span class="af-v2-dot" data-tone=tone_val aria-hidden="true"></span>
                                        {tt(context, label)}
                                    </span>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <span class="af-v2-chip af-tag">
                                        {tt(context, label)}
                                    </span>
                                }
                                .into_any()
                            }
                        }}
                    </Show>
                    <Show when=move || {
                        key_expiry.get().is_some_and(|info| {
                            info.is_warn && info.kind != TailscaleKeyExpiryKind::Expired
                        })
                    }>
                        {move || {
                            key_expiry.get().and_then(|info| {
                                if info.kind == TailscaleKeyExpiryKind::Expired {
                                    return None;
                                }
                                let tone = info.v2_tone()?;
                                let chip_text = info.render_summary(context);
                                let title_str = fmt_time(context, &info.raw);
                                Some(view! {
                                    <span
                                        class="af-v2-chip"
                                        data-tone=tone
                                        title=title_str
                                    >
                                        <Icon name=IconName::Clock />
                                        {chip_text}
                                    </span>
                                })
                            })
                        }}
                    </Show>
                    <div class="af-v2-section-actions">
                        <ProviderControl provider="tailscale" status />
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || busy.get() || write_blocked.get()
                            title=move || write_block_title.get()
                            on:click=move |_| {
                                if runner_unavailable.get_untracked() {
                                    return;
                                }
                                let state = status
                                    .data
                                    .with_untracked(|v| text(&v["tailscale"], "state"));
                                match tailscale_primary_action(&state) {
                                    TailscalePrimaryAction::Connect => connect(false),
                                    TailscalePrimaryAction::Reauthenticate => connect(true),
                                    TailscalePrimaryAction::Disconnect => {
                                        if context.is_admin_untracked()
                                            && context.can_write_area_untracked(
                                                crate::state::PeerArea::Network,
                                            )
                                        {
                                            down.set(true);
                                        }
                                    }
                                }
                            }
                        >
                            {move || {
                                let state = status.data.with(|v| text(&v["tailscale"], "state"));
                                tt(context, tailscale_primary_action(&state).label())
                            }}
                        </button>
                        <ActionMenu label="More Tailscale actions">
                            <Show when=move || {
                                let state = status.data.with(|v| text(&v["tailscale"], "state"));
                                tailscale_primary_action(&state)
                                    != TailscalePrimaryAction::Reauthenticate
                            }>
                                <button
                                    type="button"
                                    class="af-btn"
                                    disabled=move || busy.get() || write_blocked.get()
                                    title=move || write_block_title.get()
                                    on:click=move |_| connect(true)
                                >
                                    {move || tt(context, "Reauthenticate")}
                                </button>
                            </Show>
                            <button
                                type="button"
                                class="af-btn"
                                data-tone="danger"
                                disabled=move || busy.get() || write_blocked.get()
                                title=move || write_block_title.get()
                                on:click=move |_| {
                                    if !runner_unavailable.get_untracked()
                                        && context.is_admin_untracked()
                                        && context
                                            .can_write_area_untracked(crate::state::PeerArea::Network)
                                    {
                                        logout_error.set(None);
                                        logout.set(true);
                                    }
                                }
                            >
                                {move || tt(context, "Log out")}
                            </button>
                        </ActionMenu>
                    </div>
                </div>

                <div class="af-v2-panel">
                    <dl class="af-v2-facts" data-cols="4">
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "This device")}</dt>
                            <dd class="af-v2-fact-value af-net-fact-text">
                                {move || {
                                    if runner_unavailable.get() {
                                        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                    }
                                    let (short_name, dns, ip) = status.data.with(|v| {
                                        let self_node = &v["tailscale"]["self"];
                                        (
                                            tailscale_self_short_name(self_node),
                                            text(self_node, "dns_name"),
                                            tailscale_self_primary_ip(self_node),
                                        )
                                    });
                                    if short_name.is_empty() && ip.is_empty() {
                                        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                    }
                                    let title_val = if dns.trim().is_empty() {
                                        short_name.clone()
                                    } else {
                                        dns
                                    };
                                    view! {
                                        <span class="af-net-device-line" title=title_val>
                                            {(!short_name.is_empty()).then(|| view! {
                                                <span class="af-net-device-name">{short_name}</span>
                                            })}
                                            {(!ip.is_empty()).then(|| view! {
                                                <span class="af-v2-mono af-net-device-ip">{ip}</span>
                                            })}
                                        </span>
                                    }
                                    .into_any()
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Tailnet")}</dt>
                            <dd class="af-v2-fact-value af-net-fact-text">
                                {move || {
                                    if runner_unavailable.get() {
                                        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                    }
                                    let name = status
                                        .data
                                        .with(|v| text(&v["tailscale"], "tailnet_name"));
                                    if name.trim().is_empty() {
                                        view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                    } else {
                                        let title = name.clone();
                                        view! {
                                            <span class="af-v2-mono" title=title>{name}</span>
                                        }
                                        .into_any()
                                    }
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Routing")}</dt>
                            <dd class="af-v2-fact-value af-net-fact-text">
                                {move || {
                                    if runner_unavailable.get() {
                                        fmt_or_dash("")
                                    } else {
                                        status
                                            .data
                                            .with(|v| tailscale_routing_summary(context, &v["tailscale"]))
                                    }
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Daemon")}</dt>
                            <dd class="af-v2-fact-value">
                                {move || {
                                    if runner_unavailable.get() {
                                        view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                    } else {
                                        let (label, tone) = status.data.with(|v| {
                                            service_state_v2_meta(&text(
                                                &v["tailscale"],
                                                "service_state",
                                            ))
                                        });
                                        view! {
                                            <span class="af-v2-status" data-tone=tone>
                                                <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                                {tt(context, label)}
                                            </span>
                                        }
                                        .into_any()
                                    }
                                }}
                            </dd>
                        </div>
                    </dl>
                    <dl class="af-v2-facts" data-cols="4">
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Tailscale IPs")}</dt>
                            <dd class="af-v2-fact-value af-net-ip-list">
                                {move || {
                                    let ips = if runner_unavailable.get() {
                                        String::new()
                                    } else {
                                        status.data.with(|v| tailscale_self_ips(&v["tailscale"]["self"]))
                                    };
                                    if ips.trim().is_empty() {
                                        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                    }
                                    let items: Vec<String> = ips.split(", ").map(str::to_string).collect();
                                    let last = items.len().saturating_sub(1);
                                    items
                                        .into_iter()
                                        .enumerate()
                                        .map(move |(idx, ip)| {
                                            let is_last = idx == last;
                                            let token = if is_last { ip } else { format!("{ip},") };
                                            view! {
                                                <span class="af-v2-mono af-net-ip-token">{token}</span>
                                                {(!is_last).then_some(" ")}
                                            }
                                        })
                                        .collect_view()
                                        .into_any()
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "MagicDNS")}</dt>
                            <dd class="af-v2-fact-value af-net-fact-text">
                                {move || {
                                    if runner_unavailable.get() {
                                        return fmt_or_dash("").into_any();
                                    }
                                    status.data.with(|v| match v["tailscale"]["magic_dns"].as_bool() {
                                        Some(true) => {
                                            let suffix = text(&v["tailscale"], "magic_dns_suffix");
                                            let suffix = suffix.trim();
                                            if suffix.is_empty() {
                                                tt(context, "On").into_any()
                                            } else {
                                                let template = tt(context, "On · {suffix}");
                                                crate::tabs::l10n::render_template_with_mono(
                                                    &template,
                                                    &[("suffix", suffix)],
                                                )
                                                .into_any()
                                            }
                                        }
                                        Some(false) => tt(context, "Off").into_any(),
                                        None => fmt_or_dash("").into_any(),
                                    })
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Version")}</dt>
                            <dd class="af-v2-fact-value">
                                {move || {
                                    if runner_unavailable.get() {
                                        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                    }
                                    let ver = status.data.with(|v| text(&v["tailscale"], "version"));
                                    if ver.trim().is_empty() {
                                        view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                    } else {
                                        let title = ver.clone();
                                        view! {
                                            <span class="af-v2-mono" title=title>{ver}</span>
                                        }
                                        .into_any()
                                    }
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Key expiry")}</dt>
                            <dd
                                class="af-v2-fact-value"
                                title=move || {
                                    key_expiry
                                        .get()
                                        .map(|info| fmt_time(context, &info.raw))
                                        .unwrap_or_default()
                                }
                            >
                                {move || {
                                    if runner_unavailable.get() {
                                        return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                    }
                                    match key_expiry.get() {
                                        Some(info) => {
                                            if let Some(tone) = info.v2_tone() {
                                                view! {
                                                    <span class="af-v2-status" data-tone=tone>
                                                        <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                                        {info.render_fact(context)}
                                                    </span>
                                                }
                                                .into_any()
                                            } else {
                                                view! { <span>{info.render_fact(context)}</span> }.into_any()
                                            }
                                        }
                                        None => view! { <span>{tt(context, "No expiry")}</span> }.into_any(),
                                    }
                                }}
                            </dd>
                        </div>
                    </dl>
                </div>

                <p class="af-net-footnote">
                    {move || {
                        tt(
                            context,
                            "Authentication uses Tailscale's interactive login. This server does not accept auth keys.",
                        )
                    }}
                </p>
            </section>

            // The saved routing settings cannot be read while the runner is down, so the
            // form is hidden rather than showing unknown values as "off" / "Up to date". The
            // runner-down message above covers the tab, as on WireGuard and Outline.
            <section
                class="af-v2-section min-w-0 max-w-full"
                class:hidden=move || runner_unavailable.get()
                data-testid="tailscale-routing"
            >
                <div class="af-v2-section-head">
                    <h3>{move || tt(context, "Routing")}</h3>
                </div>

                <div class="af-net-ts-routing-grid">
                    <div class="af-v2-panel af-net-ts-panel">
                        <div class="af-net-ts-panel-head">
                            <h4 class="af-v2-row-title">{move || tt(context, "Subnet routes")}</h4>
                            <p class="af-v2-row-desc">
                                {move || {
                                    tt(
                                        context,
                                        "Routes require approval in the Tailscale admin console. Clear the field and save to withdraw all routes.",
                                    )
                                }}
                            </p>
                        </div>
                        <div class="af-net-ts-panel-body">
                            <label class="block min-w-0" for=routes_input_for>
                                <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                                    {move || tt(context, "Advertised subnet routes")}
                                </span>
                                <input
                                    id=routes_input_id
                                    node_ref=routes_input_ref
                                    class="af-input af-v2-mono w-full min-w-0"
                                    type="text"
                                    placeholder="192.168.1.0/24, 10.0.0.0/8"
                                    autocomplete="off"
                                    prop:value=move || text(&draft_value(routes), "routes")
                                    on:input=move |event| {
                                        edit(routes, "routes", json!(event_target_value(&event)));
                                    }
                                />
                            </label>
                            <Show when=move || {
                                !runner_unavailable.get()
                                    && route_approvals
                                        .get()
                                        .is_some_and(|items| !items.is_empty())
                            }>
                                <ul class="af-v2-rows af-net-route-list">
                                    <For
                                        each=move || route_approvals.get().unwrap_or_default()
                                        key=|(route, approved)| format!("{route}:{approved}")
                                        children=move |(route, approved)| {
                                            let tone = if approved { "ok" } else { "warn" };
                                            let status_cls = if approved {
                                                "af-v2-status af-status af-status-ok"
                                            } else {
                                                "af-v2-status af-status af-status-warn"
                                            };
                                            view! {
                                                <li class="af-v2-row af-net-route-row">
                                                    <span class="af-v2-mono break-all">{route}</span>
                                                    <span class=status_cls data-tone=tone>
                                                        {move || tt(
                                                            context,
                                                            if approved {
                                                                "Approved"
                                                            } else {
                                                                "Awaiting approval in the admin console"
                                                            },
                                                        )}
                                                    </span>
                                                </li>
                                            }
                                        }
                                    />
                                </ul>
                            </Show>
                        </div>
                        <div class="af-net-ts-panel-foot">
                            <div class="af-actions">
                                <Show when=move || routes.with(FormDraft::is_dirty)>
                                    <button
                                        type="button"
                                        class="af-btn"
                                        data-tone="accent"
                                        disabled=move || busy.get() || write_blocked.get()
                                        title=move || write_block_title.get()
                                        on:click=move |_| save_routes.run(focused_element())
                                    >
                                        {move || {
                                            if busy.get() {
                                                tt(context, "Common.saving")
                                            } else {
                                                tt(context, "Save advertised routes")
                                            }
                                        }}
                                    </button>
                                    <button
                                        type="button"
                                        class="af-btn"
                                        disabled=move || busy.get()
                                        on:click=move |_| {
                                            focus_routes_input();
                                            routes.update(FormDraft::reset);
                                        }
                                    >
                                        {move || tt(context, "Common.discardChanges")}
                                    </button>
                                </Show>
                                <span
                                    role="status"
                                    class=move || {
                                        if routes.with(FormDraft::is_dirty) {
                                            "af-net-draft-status af-net-draft-status--dirty"
                                        } else {
                                            "af-net-draft-status"
                                        }
                                    }
                                >
                                    {move || {
                                        if routes.with(FormDraft::is_dirty) {
                                            tt(context, "Common.unsavedChanges")
                                        } else {
                                            tt(context, "Common.upToDate")
                                        }
                                    }}
                                </span>
                            </div>
                        </div>
                    </div>

                    <div class="af-v2-panel af-subsection af-net-ts-panel">
                        <div class="af-net-ts-panel-head">
                            <h4 class="af-v2-row-title">
                                {move || tt(context, "Exit node and route acceptance")}
                            </h4>
                        </div>
                        <div class="af-v2-rows af-net-ts-settings">
                            <DraftCheck
                                draft
                                field="accept_routes"
                                label="Accept routes from other nodes"
                            />
                            <DraftCheck
                                draft
                                field="advertise_exit_node"
                                label="Advertise this host as an exit node"
                            />
                            <div class="af-v2-row af-setting-row">
                                <div class="af-setting-text">
                                    <label class="af-v2-row-title" for=exit_select_id.clone()>
                                        {move || tt(context, "Use exit node")}
                                    </label>
                                </div>
                                <div class="af-setting-control af-net-ts-select-ctl">
                                    <select
                                        id=exit_select_id
                                        node_ref=exit_select_ref
                                        class="af-v2-select af-input w-full min-w-0"
                                        prop:value=move || {
                                            let _ = exit_node_options.get();
                                            selected_exit_node_option.get()
                                        }
                                        on:change=move |event| {
                                            let selected = event_target_value(&event);
                                            if selected == EXIT_NODE_OTHER_VALUE {
                                                other_mode.set(true);
                                                exit_node_error.set(None);
                                                return;
                                            }
                                            other_mode.set(false);
                                            exit_node_error.set(None);
                                            let is_empty = selected.trim().is_empty();
                                            edit(draft, "exit_node", json!(selected));
                                            if is_empty {
                                                edit(draft, "exit_node_allow_lan_access", json!(false));
                                            }
                                        }
                                    >
                                        <For
                                            each=move || exit_node_options.get()
                                            key=|opt| opt.clone()
                                            children=move |opt| {
                                                let value = opt.value.clone();
                                                let selected_value = opt.value.clone();
                                                let opt_for_label = opt.clone();
                                                view! {
                                                    <option
                                                        value=value
                                                        prop:selected=move || {
                                                            selected_exit_node_option.get()
                                                                == selected_value
                                                        }
                                                    >
                                                        {move || opt_for_label.render_label(context)}
                                                    </option>
                                                }
                                            }
                                        />
                                    </select>
                                </div>
                            </div>
                            <Show when=move || selected_exit_node_option.get() == EXIT_NODE_OTHER_VALUE>
                                <div class="af-net-ts-other-row">
                                    <div class="af-v2-field min-w-0">
                                        <label for=move || exit_input_id.get_value()>
                                            {move || tt(context, "Exit node IP")}
                                        </label>
                                        <input
                                            id=move || exit_input_id.get_value()
                                            class="af-v2-input af-v2-input--mono af-input w-full min-w-0"
                                            type="text"
                                            placeholder="100.64.0.1"
                                            autocomplete="off"
                                            aria-invalid=move || {
                                                exit_node_error.get().is_some().then_some("true")
                                            }
                                            aria-describedby=move || {
                                                exit_node_error
                                                    .get()
                                                    .is_some()
                                                    .then(|| exit_error_id.get_value())
                                            }
                                            prop:value=move || text(&draft_value(draft), "exit_node")
                                            on:input=move |event| {
                                                let val = event_target_value(&event);
                                                edit(draft, "exit_node", json!(val));
                                                if exit_node_error.get_untracked().is_some()
                                                    && validate_exit_node_input(&val).is_ok()
                                                {
                                                    exit_node_error.set(None);
                                                }
                                            }
                                            on:blur=move |_| {
                                                let current = text(&draft_value(draft), "exit_node");
                                                exit_node_error
                                                    .set(validate_exit_node_input(&current).err());
                                            }
                                        />
                                    </div>
                                    <Show when=move || exit_node_error.get().is_some()>
                                        <p
                                            id=move || exit_error_id.get_value()
                                            role="alert"
                                            class="af-net-field-error"
                                        >
                                            {move || exit_node_error.get().map(|err| tt(context, err))}
                                        </p>
                                    </Show>
                                </div>
                            </Show>
                            <Show when=move || {
                                selected_exit_node_option.get() != EXIT_NODE_OTHER_VALUE
                                    && exit_node_error.get().is_some()
                            }>
                                <div class="af-net-ts-other-row">
                                    <p
                                        id=move || exit_error_id.get_value()
                                        role="alert"
                                        class="af-net-field-error"
                                    >
                                        {move || exit_node_error.get().map(|err| tt(context, err))}
                                    </p>
                                </div>
                            </Show>
                            <SettingRow
                                title="Allow LAN access when using an exit node"
                                title_id=lan_title_id.clone()
                            >
                                <button
                                    type="button"
                                    role="switch"
                                    class="af-btn"
                                    aria-labelledby=lan_title_id
                                    aria-checked=move || {
                                        if draft_value(draft)["exit_node_allow_lan_access"]
                                            .as_bool()
                                            .unwrap_or(false)
                                        {
                                            "true"
                                        } else {
                                            "false"
                                        }
                                    }
                                    disabled=move || text(&draft_value(draft), "exit_node").trim().is_empty()
                                    title=move || {
                                        if text(&draft_value(draft), "exit_node").trim().is_empty() {
                                            tt(context, "Select an exit node to allow LAN access")
                                        } else {
                                            String::new()
                                        }
                                    }
                                    on:click=move |_| {
                                        if text(&draft_value(draft), "exit_node").trim().is_empty() {
                                            return;
                                        }
                                        context.haptic(6);
                                        let current = draft_value(draft)["exit_node_allow_lan_access"]
                                            .as_bool()
                                            .unwrap_or(false);
                                        edit(draft, "exit_node_allow_lan_access", json!(!current));
                                    }
                                ></button>
                            </SettingRow>
                        </div>
                        <div class="af-net-ts-panel-foot">
                            <div class="af-actions">
                                <Show when=move || draft.with(FormDraft::is_dirty)>
                                    <button
                                        type="button"
                                        class="af-btn"
                                        data-tone="accent"
                                        disabled=move || busy.get() || write_blocked.get()
                                        title=move || write_block_title.get()
                                        on:click=move |_| save_settings.run(focused_element())
                                    >
                                        {move || {
                                            if busy.get() {
                                                tt(context, "Common.saving")
                                            } else {
                                                tt(context, "Common.saveChanges")
                                            }
                                        }}
                                    </button>
                                    <button
                                        type="button"
                                        class="af-btn"
                                        // Choosing "Other…" alone changes nothing, so Discard follows the
                                        // draft like the status beside it; picking another option leaves it.
                                        disabled=move || busy.get()
                                        on:click=move |_| {
                                            focus_exit_select();
                                            draft.update(FormDraft::reset);
                                            other_mode.set(false);
                                            exit_node_error.set(None);
                                        }
                                    >
                                        {move || tt(context, "Common.discardChanges")}
                                    </button>
                                </Show>
                                <span
                                    role="status"
                                    class=move || {
                                        if draft.with(FormDraft::is_dirty) {
                                            "af-net-draft-status af-net-draft-status--dirty"
                                        } else {
                                            "af-net-draft-status"
                                        }
                                    }
                                >
                                    {move || {
                                        if draft.with(FormDraft::is_dirty) {
                                            tt(context, "Common.unsavedChanges")
                                        } else {
                                            tt(context, "Common.upToDate")
                                        }
                                    }}
                                </span>
                            </div>
                        </div>
                    </div>
                </div>
            </section>

            <section class="af-v2-section min-w-0 max-w-full">
                <div class="af-v2-section-head">
                    <h3>{move || tt(context, "Tailnet devices")}</h3>
                </div>
                <Show
                    when=move || !(runner_unavailable.get() && peer_rows.with(Vec::is_empty))
                    fallback=move || {
                        view! {
                            <div class="af-v2-panel">
                                <div class="af-v2-empty">
                                    {move || tt(context, "Unavailable while the runner is down")}
                                </div>
                            </div>
                        }
                    }
                >
                    <div class="af-v2-panel af-net-ts-grid-panel">
                        <DataGrid
                            v2=true
                            row_key="row_key"
                            label="Tailscale mesh peers"
                            rows=peer_rows
                            count_label=GridCountLabel::new("Network.oneDevice", "{n} devices")
                            search_placeholder="Filter devices"
                            columns=vec![
                                GridColumn::new("node_display", "Node")
                                    .medium()
                                    .primary()
                                    .icon_from("device_icon"),
                                GridColumn::new("status_display", "Status")
                                    .medium()
                                    .status_tone("status_tone"),
                                GridColumn::new("tailscale_ip", "IP")
                                    .with_class("af-net-ts-col-ip"),
                                GridColumn::new("connection_display", "Network.connection")
                                    .with_class("af-net-ts-col-conn"),
                                GridColumn::new("os", "OS")
                                    .narrow()
                                    .with_class("af-net-ts-col-os"),
                                GridColumn::new("exit_node_display", "Exit node"),
                                GridColumn::bytes("rx_bytes", "RX"),
                                GridColumn::bytes("tx_bytes", "TX"),
                            ]
                        />
                    </div>
                </Show>
            </section>
        <ConfirmDialog
            open=down
            title="Disconnect Tailscale?"
            message="This host will leave the active mesh connection. Your current connection may be interrupted."
            busy
            danger=true
            on_confirm=Callback::new(move |()| {
                if busy.get_untracked()
                    || runner_unavailable.get_untracked()
                    || !context.is_admin_untracked()
                    || !context.can_write_area_untracked(crate::state::PeerArea::Network)
                {
                    return;
                }
                action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
                let ticket = action_ticket.get_untracked();
                let fence = crate::tabs::busy::AreaFence::capture(
                    context,
                    crate::state::PeerArea::Network,
                    true,
                    true,
                    action_ticket,
                    ticket,
                );
                busy.set(true);
                let mut busy_guard =
                    crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
                spawn_local(async move {
                    let result = ApiClient
                        .post("/api/v1/admin/network/tailscale/disconnect", None)
                        .await;
                    if busy.try_get_untracked().is_none() || !fence.is_valid() {
                        return;
                    }
                    busy_guard.release();
                    match result {
                        Ok(_) => {
                            if down.try_get_untracked().is_some() {
                                down.set(false);
                                auth_url.set(String::new());
                                status.refresh();
                            }
                            context.toast(tt(context, "Tailscale disconnected"), false);
                        }
                        Err(error) => context.toast(tt(context, &error.message), true),
                    }
                });
            })
        />
        <ConfirmDialog
            open=logout
            title="Log out Tailscale node?"
            message="Logging out expires this node key and removes active tailnet connectivity until you re-authenticate."
            busy
            danger=true
            on_confirm=Callback::new(move |()| {
                if busy.get_untracked()
                    || runner_unavailable.get_untracked()
                    || !context.is_admin_untracked()
                    || !context.can_write_area_untracked(crate::state::PeerArea::Network)
                {
                    return;
                }
                action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
                let ticket = action_ticket.get_untracked();
                let fence = crate::tabs::busy::AreaFence::capture(
                    context,
                    crate::state::PeerArea::Network,
                    true,
                    true,
                    action_ticket,
                    ticket,
                );
                logout_error.set(None);
                busy.set(true);
                let mut busy_guard =
                    crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
                spawn_local(async move {
                    let result = ApiClient
                        .post("/api/v1/admin/network/tailscale/logout", None)
                        .await;
                    if busy.try_get_untracked().is_none() || !fence.is_valid() {
                        return;
                    }
                    busy_guard.release();
                    match result {
                        Ok(value) => {
                            if logout.try_get_untracked().is_some() {
                                logout.set(false);
                                auth_url.set(String::new());
                                logout_error.set(None);
                                status.refresh();
                            }
                            context.toast(tt(context, tailscale_logout_message(&value)), false);
                        }
                        Err(error) => {
                            if logout.try_get_untracked().is_some() {
                                logout.set(false);
                                logout_error.set(Some(error.message.clone()));
                            }
                            context.toast(tt(context, &error.message), true);
                        }
                    }
                });
            })
        />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_logout_message_falls_back_when_empty_or_missing() {
        assert_eq!(
            tailscale_logout_message(&json!({"message": "Node logged out"})),
            "Node logged out"
        );
        assert_eq!(
            tailscale_logout_message(&json!({"message": "  "})),
            "Logged out from Tailscale."
        );
        assert_eq!(
            tailscale_logout_message(&json!({})),
            "Logged out from Tailscale."
        );
    }

    #[test]
    fn connection_action_matches_tailscale_state() {
        assert_eq!(
            tailscale_primary_action("running"),
            TailscalePrimaryAction::Disconnect
        );
        assert_eq!(tailscale_primary_action("running").label(), "Disconnect");
        assert_eq!(
            tailscale_primary_action("needs_approval"),
            TailscalePrimaryAction::Reauthenticate
        );
        assert_eq!(
            tailscale_primary_action("needs_approval").label(),
            "Reauthenticate"
        );
        for state in [
            "needs_login",
            "stopped",
            "not_installed",
            "error",
            "",
            "unknown",
        ] {
            assert_eq!(
                tailscale_primary_action(state),
                TailscalePrimaryAction::Connect,
                "{state}"
            );
            assert_eq!(tailscale_primary_action(state).label(), "Connect");
        }
    }

    #[test]
    fn exit_node_options_include_direct_peers_custom_from_baseline_and_other() {
        let peers = [
            json!({
                "hostname": "zeta-exit",
                "dns_name": "zeta-exit.tail.ts.net.",
                "tailscale_ip": "100.64.0.20",
                "online": false,
                "exit_node_option": true
            }),
            json!({
                "hostname": "",
                "dns_name": "alpha-gw.tail.ts.net.",
                "tailscale_ip": "100.64.0.11",
                "online": true,
                "exit_node_option": true
            }),
            json!({
                "hostname": "regular-peer",
                "tailscale_ip": "100.64.0.30",
                "online": true,
                "exit_node_option": false
            }),
        ];

        let opts = build_exit_node_options(&peers, "");
        assert_eq!(opts.len(), 4);
        assert_eq!(opts[0].value, "");
        assert_eq!(opts[0].label, ExitNodeOptionLabel::Direct);
        // Online exit node first, with hostname falling back to short DNS label.
        assert_eq!(opts[1].value, "100.64.0.11");
        assert_eq!(
            opts[1].label,
            ExitNodeOptionLabel::Peer {
                hostname: "alpha-gw".into(),
                ip: "100.64.0.11".into()
            }
        );
        assert_eq!(opts[2].value, "100.64.0.20");
        assert_eq!(
            opts[2].label,
            ExitNodeOptionLabel::Peer {
                hostname: "zeta-exit".into(),
                ip: "100.64.0.20".into()
            }
        );
        assert_eq!(opts[3].value, EXIT_NODE_OTHER_VALUE);
        assert_eq!(opts[3].label, ExitNodeOptionLabel::Other);

        // Saved baseline matching a known peer does not append Custom, still ends with Other….
        let with_peer = build_exit_node_options(&peers, "100.64.0.11");
        assert_eq!(with_peer.len(), 4);
        assert_eq!(with_peer[3].label, ExitNodeOptionLabel::Other);

        // Saved baseline not in peers appends Custom before Other….
        let with_custom = build_exit_node_options(&peers, "100.64.99.9");
        assert_eq!(with_custom.len(), 5);
        assert_eq!(with_custom[3].value, "100.64.99.9");
        assert_eq!(
            with_custom[3].label,
            ExitNodeOptionLabel::Custom("100.64.99.9".into())
        );
        assert_eq!(with_custom[4].value, EXIT_NODE_OTHER_VALUE);
        assert_eq!(with_custom[4].label, ExitNodeOptionLabel::Other);

        // Switching the draft away from Custom keeps Custom available because options come from baseline.
        assert_eq!(
            exit_node_select_value(&with_custom, "100.64.0.11", false),
            "100.64.0.11"
        );
        assert_eq!(exit_node_select_value(&with_custom, "", false), "");
        assert_eq!(
            exit_node_select_value(&with_custom, "100.64.99.9", false),
            "100.64.99.9"
        );
        // Picking Other… stays on Other… even when the draft currently holds a listed value.
        assert_eq!(
            exit_node_select_value(&with_custom, "100.64.0.11", true),
            EXIT_NODE_OTHER_VALUE
        );
        // Typing an unlisted free-text value resolves to Other….
        assert_eq!(
            exit_node_select_value(&with_custom, "100.64.55.5", false),
            EXIT_NODE_OTHER_VALUE
        );
    }

    #[test]
    fn peers_sort_online_first_then_by_node_name_and_classify_status() {
        let now = af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-02T10:00:00Z")
            .expect("valid now");
        let mut peers = [
            json!({
                "hostname": "charlie",
                "tailscale_ip": "100.64.0.3",
                "online": false,
                "last_seen": "2026-12-02T09:00:00Z",
                "key_expired": false
            }),
            json!({
                "hostname": "bravo",
                "tailscale_ip": "100.64.0.2",
                "online": true
            }),
            json!({
                "hostname": "",
                "dns_name": "alpha.tail.ts.net.",
                "tailscale_ip": "100.64.0.1",
                "online": true
            }),
            json!({
                "hostname": "delta",
                "tailscale_ip": "100.64.0.4",
                "online": false,
                "last_seen": "0001-01-01T00:00:00Z",
                "key_expired": true
            }),
        ];
        sort_tailscale_peers(&mut peers);
        let names: Vec<String> = peers.iter().map(peer_node_name).collect();
        assert_eq!(names, vec!["alpha", "bravo", "charlie", "delta"]);

        assert_eq!(peer_status(&peers[0], now), PeerStatus::Online);
        assert_eq!(
            peer_status(&peers[2], now),
            PeerStatus::OfflineWithAge(3_600.0)
        );
        assert_eq!(peer_status(&peers[3], now), PeerStatus::KeyExpired);
        assert_eq!(
            peer_status(
                &json!({"online": false, "last_seen": "0001-01-01T00:00:00Z"}),
                now
            ),
            PeerStatus::Offline
        );
        assert_eq!(
            peer_status(&json!({"online": false}), now),
            PeerStatus::Offline
        );
    }

    #[test]
    fn key_expiry_status_distinguishes_normal_warn_today_expired_and_absent() {
        let now = af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-02T00:00:00Z")
            .expect("valid now");

        // Absent / empty / Go zero time -> omitted.
        assert_eq!(tailscale_key_expiry_status(&json!({}), now), None);
        assert_eq!(
            tailscale_key_expiry_status(&json!({"key_expiry": ""}), now),
            None
        );
        assert_eq!(
            tailscale_key_expiry_status(&json!({"key_expiry": "0001-01-01T00:00:00Z"}), now),
            None
        );

        // >= 14 days -> Normal.
        let normal = tailscale_key_expiry_status(
            &json!({"key_expiry": "2027-01-01T00:00:00Z", "key_expired": false}),
            now,
        )
        .expect("normal expiry");
        assert!(!normal.is_warn);
        assert_eq!(normal.v2_tone(), None);
        assert_eq!(normal.fact_key(), ("In {n} days", Some(30)));

        // < 14 days -> Warn, floored whole days.
        let warn = tailscale_key_expiry_status(
            &json!({"key_expiry": "2026-12-07T00:00:00Z", "key_expired": false}),
            now,
        )
        .expect("warn expiry");
        assert!(warn.is_warn);
        assert_eq!(warn.v2_tone(), Some("warn"));
        assert_eq!(warn.summary_key(), ("Key expires in {n} days", Some(5)));
        assert_eq!(warn.fact_key(), ("In {n} days", Some(5)));

        // < 1 day remaining -> Today.
        let today = tailscale_key_expiry_status(
            &json!({"key_expiry": "2026-12-02T12:00:00Z", "key_expired": false}),
            now,
        )
        .expect("today expiry");
        assert_eq!(today.kind, TailscaleKeyExpiryKind::Today);
        assert_eq!(today.summary_key(), ("Key expires today", None));
        assert_eq!(today.fact_key(), ("Today", None));

        // Past timestamp -> Expired.
        let past = tailscale_key_expiry_status(
            &json!({"key_expiry": "2026-11-01T00:00:00Z", "key_expired": false}),
            now,
        )
        .expect("past expiry");
        assert_eq!(past.kind, TailscaleKeyExpiryKind::Expired);
        assert_eq!(past.v2_tone(), Some("bad"));
        assert_eq!(past.fact_key(), ("Expired", None));

        // Explicit key_expired flag -> Expired even without timestamp.
        let flagged = tailscale_key_expiry_status(&json!({"key_expired": true}), now)
            .expect("flagged expiry");
        assert_eq!(flagged.kind, TailscaleKeyExpiryKind::Expired);
        assert_eq!(flagged.v2_tone(), Some("bad"));
    }

    #[test]
    fn subnet_route_approvals_omit_when_backend_key_is_absent_and_deduplicate() {
        assert_eq!(
            subnet_route_approvals(&json!({"advertised_routes": ["10.0.0.0/24"]})),
            None
        );
        assert_eq!(
            subnet_route_approvals(&json!({
                "advertised_routes": [
                    "10.0.0.0/24",
                    " 10.0.0.0/24 ",
                    "FD00::/64",
                    "fd00::/64",
                    "192.168.1.0/24",
                    ""
                ],
                "approved_routes": ["10.0.0.0/24", "fd00::/64"]
            })),
            Some(vec![
                ("10.0.0.0/24".into(), true),
                ("FD00::/64".into(), true),
                ("192.168.1.0/24".into(), false),
            ])
        );
    }

    #[test]
    fn tailscale_health_lines_deduplicates_while_preserving_order() {
        assert_eq!(
            tailscale_health_lines(&json!([
                " Route pending ",
                "",
                "Route pending",
                "Key expires soon",
                "  ",
                "Key expires soon"
            ])),
            vec!["Route pending".to_string(), "Key expires soon".to_string()]
        );
        assert_eq!(
            tailscale_health_lines(&json!("  Single warning  ")),
            vec!["Single warning".to_string()]
        );
        assert!(tailscale_health_lines(&json!("   ")).is_empty());
    }

    #[test]
    fn tailscale_runner_unavailable_head_chip_and_error_dedup() {
        let runner_down = json!({
            "runner_available": false,
            "wireguard": { "error": "Privileged VPN runner is unavailable: socket missing." },
            "tailscale": {
                "state": "error",
                "error": "Privileged VPN runner is unavailable: socket missing."
            }
        });
        assert_eq!(tailscale_head_chip(&runner_down), ("Unavailable", None));
        assert!(!should_show_tailscale_error(&runner_down));

        let distinct_error = json!({
            "runner_available": false,
            "wireguard": { "error": "Privileged VPN runner is unavailable: socket missing." },
            "tailscale": {
                "state": "error",
                "error": "Custom tailscale failure"
            }
        });
        assert!(should_show_tailscale_error(&distinct_error));

        let normal_error = json!({
            "runner_available": true,
            "tailscale": { "state": "error", "error": "tailscaled timeout" }
        });
        assert_eq!(tailscale_head_chip(&normal_error), ("Error", Some("bad")));
        assert!(should_show_tailscale_error(&normal_error));
    }

    #[test]
    fn peer_connection_and_exit_node_labels_handle_new_and_legacy_fields() {
        assert_eq!(
            peer_connection(&json!({"connection": "direct"})),
            PeerConnection::Direct
        );
        assert_eq!(
            peer_connection(&json!({"connection": "relay", "relay": "nyc"})),
            PeerConnection::Relay("nyc".into())
        );
        assert_eq!(
            peer_connection(&json!({"connection": "relay"})),
            PeerConnection::RelayUnknown
        );
        assert_eq!(peer_connection(&json!({})), PeerConnection::None);

        assert_eq!(
            peer_exit_node_label(&json!({"exit_node": true, "exit_node_option": true})),
            "In use"
        );
        assert_eq!(
            peer_exit_node_label(&json!({"exit_node": false, "exit_node_option": true})),
            "Available"
        );
        assert_eq!(peer_exit_node_label(&json!({})), "");
    }

    #[test]
    fn exit_node_input_validation_mirrors_runner_ip_requirement() {
        // Empty / whitespace clears the exit node (direct routing).
        assert_eq!(validate_exit_node_input(""), Ok(()));
        assert_eq!(validate_exit_node_input("   "), Ok(()));
        // Valid IPv4 and IPv6 addresses (including surrounding whitespace trimmed on save).
        assert_eq!(validate_exit_node_input("100.64.0.21"), Ok(()));
        assert_eq!(validate_exit_node_input("  100.100.100.100  "), Ok(()));
        assert_eq!(validate_exit_node_input("fd7a:115c:a1e0::21"), Ok(()));
        // Hostnames, CIDRs, ports, and malformed strings are rejected.
        for invalid in [
            "nova",
            "nova.tail.ts.net",
            "100.64.0.21/32",
            "100.64.0.21:41641",
            "999.64.0.1",
            "100.64.0",
            "not an ip",
        ] {
            assert_eq!(
                validate_exit_node_input(invalid),
                Err("Exit node must be a Tailscale IP address"),
                "expected rejection for {invalid:?}"
            );
        }
    }

    #[test]
    fn tailnet_row_key_prefers_stable_id_then_key_then_name() {
        let peer = json!({
            "id": "peer-nova", "public_key": "KEY", "hostname": "nova",
            "dns_name": "nova.mesh.ts.net", "tailscale_ip": "100.64.0.21"
        });
        assert_eq!(tailscale_peer_row_key(&peer), "peer-nova");
        assert_eq!(
            tailscale_peer_row_key(&json!({ "id": "", "public_key": "KEY", "hostname": "nova" })),
            "KEY"
        );
        assert_eq!(
            tailscale_peer_row_key(&json!({ "dns_name": "nova.mesh.ts.net" })),
            "nova.mesh.ts.net"
        );
        assert_eq!(
            tailscale_peer_row_key(&json!({ "hostname": "nova" })),
            "nova"
        );
        assert_eq!(
            tailscale_peer_row_key(&json!({ "tailscale_ip": "100.64.0.21" })),
            "100.64.0.21"
        );
    }

    #[test]
    fn peer_status_v2_tone_and_device_icon_map_tailnet_devices() {
        assert_eq!(peer_status_v2_tone(&PeerStatus::Online), "ok");
        assert_eq!(peer_status_v2_tone(&PeerStatus::Offline), "idle");
        assert_eq!(
            peer_status_v2_tone(&PeerStatus::OfflineWithAge(3_600.0)),
            "idle"
        );
        assert_eq!(peer_status_v2_tone(&PeerStatus::KeyExpired), "bad");

        assert_eq!(
            tailscale_peer_device_icon(&json!({"hostname": "nova", "os": "linux"})),
            "server"
        );
        assert_eq!(
            tailscale_peer_device_icon(&json!({"hostname": "alex-laptop", "os": "macOS"})),
            "laptop"
        );
        assert_eq!(
            tailscale_peer_device_icon(&json!({"hostname": "orion-archive", "os": "linux"})),
            "hard-drive"
        );
        assert_eq!(
            tailscale_peer_device_icon(&json!({"hostname": "maya-phone", "os": "iOS"})),
            "smartphone"
        );
        assert_eq!(
            tailscale_peer_device_icon(&json!({"hostname": "studio-desktop", "os": "windows"})),
            "monitor"
        );
    }

    #[test]
    fn tailscale_v2_helpers_classify_head_chips_and_deduplicate_route_health() {
        assert_eq!(
            tailscale_head_chip(
                &json!({ "runner_available": false, "tailscale": { "state": "error" } })
            ),
            ("Unavailable", None)
        );
        assert_eq!(
            tailscale_head_chip(
                &json!({ "runner_available": true, "tailscale": { "state": "running" } })
            ),
            ("Running", Some("ok"))
        );
        assert_eq!(
            tailscale_head_chip(
                &json!({ "runner_available": true, "tailscale": { "state": "needs_login" } })
            ),
            ("Needs login", Some("warn"))
        );
        assert_eq!(
            tailscale_head_chip(
                &json!({ "runner_available": true, "tailscale": { "state": "error" } })
            ),
            ("Error", Some("bad"))
        );
        assert_eq!(
            tailscale_head_chip(
                &json!({ "runner_available": true, "tailscale": { "state": "stopped" } })
            ),
            ("Stopped", None)
        );

        let ts = json!({
            "advertised_routes": ["10.66.66.0/24", "198.51.100.0/24"],
            "approved_routes": ["10.66.66.0/24"],
            "health": [
                "Subnet route 198.51.100.0/24 is awaiting approval in the Tailscale admin console.",
                "This node key expires in 9 days; reauthenticate to avoid losing tailnet access.",
                "DERP relay latency elevated"
            ]
        });
        assert_eq!(tailscale_pending_routes(&ts), vec!["198.51.100.0/24"]);
        assert_eq!(
            tailscale_unclaimed_health_lines(&ts, true),
            vec!["DERP relay latency elevated"]
        );
        assert_eq!(
            tailscale_unclaimed_health_lines(&ts, false),
            vec![
                "This node key expires in 9 days; reauthenticate to avoid losing tailnet access.",
                "DERP relay latency elevated"
            ]
        );
    }
}
