use super::*;
use crate::tabs::l10n::{fmt_bytes, ActionMenu};
use af_models::api_network::{
    NetworkServiceRequest, NetworkServiceResponse, WireGuardKeyPair, WireGuardPeer,
    WireGuardPeerChange, WireGuardPeerRequest, WireGuardState,
};
use af_web_ui::{Icon, IconName};

pub(super) fn daemon_actions(service_state: &str) -> &'static [&'static str] {
    match service_state.trim().to_ascii_lowercase().as_str() {
        "active" | "activating" | "reloading" => &["restart", "stop"],
        "inactive" | "failed" | "dead" | "deactivating" => &["start"],
        // Same relative order as the running state: Restart, then Stop.
        _ => &["restart", "stop", "start"],
    }
}

pub(super) fn wireguard_state_v2_meta(
    state: &WireGuardState,
) -> (&'static str, Option<&'static str>) {
    match state {
        WireGuardState::Running => ("Running", Some("ok")),
        WireGuardState::Stopped => ("Stopped", None),
        WireGuardState::Error => ("Error", Some("bad")),
        WireGuardState::NotInstalled => ("Not installed", None),
        WireGuardState::Unconfigured => ("Not configured", None),
        WireGuardState::Other(_) => ("Unknown", None),
    }
}

pub(super) fn wg_status_tone(state: LinkState) -> &'static str {
    match state {
        LinkState::Connected => "ok",
        LinkState::Idle | LinkState::Never => "idle",
    }
}

/// A peer with the texts that its table row shows, searches and sorts by.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PeerRow {
    pub peer: WireGuardPeer,
    /// The name, or "Unnamed peer".
    pub label: String,
    pub link_state: LinkState,
    pub status_label: String,
    /// Seconds since the last handshake.
    pub handshake_secs: Option<f64>,
    pub handshake_age: String,
}

impl PeerRow {
    fn new(context: crate::state::AppContext, peer: WireGuardPeer, now_ms: f64) -> Self {
        let link_state = wg_link_state(&peer, now_ms);
        let handshake_secs = age_secs(&peer.latest_handshake, now_ms);
        Self {
            label: if peer.name.trim().is_empty() {
                tt(context, "Unnamed peer")
            } else {
                peer.name.clone()
            },
            link_state,
            status_label: match link_state {
                LinkState::Connected => tt(context, "Connected"),
                LinkState::Idle => tt(context, "Idle"),
                LinkState::Never => tt(context, "Never connected"),
            },
            handshake_secs,
            handshake_age: match handshake_secs {
                Some(secs) => relative_age(context, secs),
                None => tt(context, "Never"),
            },
            peer,
        }
    }

    pub(super) fn unnamed(&self) -> bool {
        self.peer.name.trim().is_empty()
    }

    /// On the interface, but not in the saved configuration.
    pub(super) fn live_only(&self) -> bool {
        !self.peer.persistent
    }

    pub(super) fn compare(&self, other: &Self, column: PeerColumn) -> std::cmp::Ordering {
        let texts =
            |read: fn(&Self) -> &str| read(self).to_lowercase().cmp(&read(other).to_lowercase());
        let counters = |read: fn(&Self) -> &str| {
            let count = |row| wg_counter(read(row)).unwrap_or(-1.0);
            count(self).total_cmp(&count(other))
        };
        match column {
            PeerColumn::Name => texts(|row| &row.label),
            PeerColumn::Status => texts(|row| &row.status_label),
            PeerColumn::AllowedIps => texts(|row| &row.peer.allowed_ips),
            PeerColumn::Endpoint => texts(|row| &row.peer.endpoint),
            PeerColumn::Handshake => self
                .handshake_secs
                .unwrap_or(f64::INFINITY)
                .total_cmp(&other.handshake_secs.unwrap_or(f64::INFINITY)),
            PeerColumn::Received => counters(|row| &row.peer.transfer_rx),
            PeerColumn::Sent => counters(|row| &row.peer.transfer_tx),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PeerColumn {
    Name,
    Status,
    AllowedIps,
    Endpoint,
    Handshake,
    Received,
    Sent,
}

pub(super) fn wg_peer_sort_key(peer: &WireGuardPeer, now_ms: f64) -> (u8, bool, String, String) {
    let rank = match wg_link_state(peer, now_ms) {
        LinkState::Connected => 0,
        LinkState::Idle => 1,
        LinkState::Never => 2,
    };
    let name = peer.name.trim().to_lowercase();
    let unnamed = name.is_empty();
    (rank, unnamed, name, peer.public_key.clone())
}

pub(super) fn wg_peer_matches_query(row: &PeerRow, query: &str, live_only_label: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    let live_hit = row.live_only() && live_only_label.to_lowercase().contains(&needle);
    live_hit
        || [
            &row.label,
            &row.status_label,
            &row.peer.allowed_ips,
            &row.peer.endpoint,
            &row.handshake_age,
            &row.peer.public_key,
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(&needle))
}

/// A byte counter as the table shows it.
fn fmt_wg_counter(context: crate::state::AppContext, raw: &str) -> String {
    match wg_counter(raw) {
        Some(count) => fmt_bytes(context, count),
        None => fmt_or_dash(raw),
    }
}

/// Stable row keys for peers, computed from `rows` in source (server) order so
/// that filtering and sorting never change a row's identity. A peer without a
/// public key is keyed by its name and allowed IPs; duplicates are numbered by
/// their order of appearance among equal keys.
pub(super) fn wg_peer_row_keys(rows: &[WireGuardPeer]) -> Vec<String> {
    let mut seen = std::collections::HashSet::with_capacity(rows.len());
    rows.iter()
        .map(|peer| {
            let trimmed = peer.public_key.trim();
            let base = if !trimmed.is_empty() {
                format!("pk:{trimmed}")
            } else {
                format!("anon:{}|{}", peer.name.trim(), peer.allowed_ips.trim())
            };
            let mut key = base.clone();
            let mut nth = 1usize;
            while !seen.insert(key.clone()) {
                nth += 1;
                key = format!("{base}#{nth}");
            }
            key
        })
        .collect()
}

/// What to call a peer when asking whether to revoke it.
pub(super) fn wg_revoke_peer_label(peer: &WireGuardPeer) -> Option<String> {
    [&peer.name, &peer.public_key]
        .into_iter()
        .map(|label| label.trim())
        .find(|label| !label.is_empty())
        .map(str::to_string)
}

pub(super) fn wg_sort_glyph(sort: Option<(PeerColumn, bool)>, column: PeerColumn) -> &'static str {
    match sort {
        Some((current, true)) if current == column => "↓",
        Some((current, false)) if current == column => "↑",
        _ => "↕",
    }
}

#[component]
pub(super) fn ProviderControl(provider: &'static str, status: StatusResource) -> impl IntoView {
    let context = app();
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let confirm = RwSignal::new(false);
    let action = RwSignal::new("start".to_string());
    let runner_down = Memo::new(move |_| status.data.with(is_runner_unavailable));
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Network);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        confirm.set(false);
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Network) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            confirm.set(false);
        }
    });
    let execute = Callback::new(move |()| {
        if busy.get_untracked()
            || runner_down.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        let command = action.get_untracked();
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
            let payload = json!(NetworkServiceRequest { action: command });
            let result = ApiClient
                .post_typed::<NetworkServiceResponse>(
                    &format!("/api/v1/admin/network/{provider}/service"),
                    Some(&payload),
                )
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(changed) => {
                    if confirm.try_get_untracked().is_some() {
                        confirm.set(false);
                        status.refresh();
                    }
                    context.toast(
                        tt(context, or_text(&changed.message, "VPN service updated")),
                        false,
                    );
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    });
    let actions = Memo::new(move |_| {
        if runner_down.get() {
            return &[][..];
        }
        status.data.with(|status| {
            daemon_actions(status.as_ref().map_or("", |status| match provider {
                "wireguard" => &status.wireguard.service_state,
                _ => &status.tailscale.service_state,
            }))
        })
    });
    view! {
        <Show when=move || !actions.with(|list| list.is_empty())>
        <div class="af-actions">
            {move || {
                actions
                    .get()
                    .iter()
                    .copied()
                    .map(move |command| {
                        view! {
                            <button
                                type="button"
                                class="af-btn"
                                data-variant="ghost"
                                disabled=move || {
                                    busy.get()
                                        || runner_down.get()
                                        || !context
                                            .can_write_area(crate::state::PeerArea::Network)
                                }
                                title=move || {
                                    if let Some(reason) = context
                                        .area_block_reason(crate::state::PeerArea::Network, true)
                                    {
                                        reason
                                    } else if runner_down.get() {
                                        tt(context, "Privileged VPN runner is unavailable.")
                                    } else {
                                        String::new()
                                    }
                                }
                                on:click=move |_| {
                                    if runner_down.get_untracked()
                                        || !context.is_admin_untracked()
                                        || !context
                                            .can_write_area_untracked(
                                                crate::state::PeerArea::Network,
                                            )
                                    {
                                        return;
                                    }
                                    action.set(command.to_string());
                                    if command == "start" {
                                        execute.run(());
                                    } else {
                                        confirm.set(true);
                                    }
                                }
                            >
                                {(command == "restart").then(|| view! {
                                    <Icon name=IconName::RefreshCw />
                                })}
                                {(command == "start").then(|| view! {
                                    <Icon name=IconName::Play />
                                })}
                                <span>
                                    {move || tt(
                                        context,
                                        match command {
                                            "start" => "Start daemon",
                                            "stop" => "Stop daemon",
                                            _ => "Restart daemon",
                                        },
                                    )}
                                </span>
                            </button>
                        }
                    })
                    .collect_view()
            }}
        </div>
        </Show>
        <ConfirmDialog
            open=confirm
            title="Change VPN daemon state?"
            message="Stopping or restarting this VPN may interrupt your connection to this host."
            busy
            danger=true
            on_confirm=execute
        />
    }
}
#[component]
pub(super) fn WireGuardSettings(status: StatusResource) -> impl IntoView {
    let context = app();
    let form = RwSignal::new(FormDraft::new(peer_form(&WireGuardStatus::default())));
    let create = RwSignal::new(false);
    let editing = RwSignal::new(false);
    let selected = RwSignal::new(WireGuardPeer::default());
    let revoke = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let generation = RwSignal::new(0u64);
    let private_key = RwSignal::new(String::new());
    let generated_public = RwSignal::new(String::new());
    let exported = RwSignal::new(String::new());
    let export_open = RwSignal::new(false);
    let filename = RwSignal::new("wg-peer.conf".to_string());
    let enrolled_key = RwSignal::new(String::new());
    let enrolled_peer = RwSignal::new(WireGuardPeer::default());
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Network);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        generation.update(|g| *g = g.wrapping_add(1));
        busy.set(false);
        create.set(false);
        editing.set(false);
        revoke.set(false);
        export_open.set(false);
        selected.set(WireGuardPeer::default());
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Network) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            generation.update(|g| *g = g.wrapping_add(1));
            busy.set(false);
            create.set(false);
            revoke.set(false);
        }
    });
    Effect::new(move |_| {
        if !create.get() {
            generation.update(|g| *g += 1);
            private_key.set(String::new());
            generated_public.set(String::new());
            enrolled_key.set(String::new());
            enrolled_peer.set(WireGuardPeer::default());
        }
        if !export_open.get() {
            exported.set(String::new());
        }
    });
    Effect::new(move |_| {
        let key = enrolled_key.get();
        if !key.is_empty() {
            let peer = with_wireguard(status, |wg| {
                wg.peers.iter().find(|peer| peer.public_key == key).cloned()
            });
            if let Some(peer) = peer {
                enrolled_peer.set(peer);
            }
        }
    });
    let prepare_export =
        move |sent: &Value, peer: &WireGuardPeer, private: &str, server: &WireGuardStatus| {
            match client_config(sent, peer, private, server) {
                Ok(config) => {
                    let name = text(sent, "name")
                        .to_lowercase()
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                                c
                            } else {
                                '-'
                            }
                        })
                        .take(48)
                        .collect::<String>();
                    filename.set(format!(
                        "{}.conf",
                        if name.trim_matches('-').is_empty() {
                            "wg-peer"
                        } else {
                            &name
                        }
                    ));
                    exported.set(config);
                    export_open.set(true);
                    create.set(false);
                }
                Err(error) => context.toast(tt(context, &error), true),
            }
        };
    Effect::new(move |_| {
        let current = text(&draft_value(form), "public_key");
        if !generated_public.get_untracked().is_empty()
            && current != generated_public.get_untracked()
        {
            private_key.set(String::new());
            generated_public.set(String::new());
        }
    });
    let generate = move || {
        if busy.get_untracked()
            || !enrolled_key.get_untracked().is_empty()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        generation.update(|g| *g = g.wrapping_add(1));
        let draft_gen = generation.get_untracked();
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
                .post_typed::<WireGuardKeyPair>("/api/v1/admin/network/wireguard/keygen", None)
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(pair) => {
                    if generation.try_get_untracked() != Some(draft_gen)
                        || create.try_get_untracked() != Some(true)
                    {
                        return;
                    }
                    if pair.public_key.is_empty() || pair.private_key.is_empty() {
                        context.toast(
                            tt(context, "The key generator returned incomplete credentials"),
                            true,
                        );
                    } else {
                        edit(form, "public_key", json!(pair.public_key));
                        generated_public.set(pair.public_key);
                        private_key.set(pair.private_key.expose_secret().to_string());
                    }
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    let save = move || {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        let sent = draft_value(form);
        let key = text(&sent, "public_key").trim().to_string();
        if key.is_empty() {
            context.toast(
                tt(context, "Generate or enter a WireGuard public key"),
                true,
            );
            return;
        }
        let keepalive = match text(&sent, "keepalive").parse::<u16>() {
            Ok(value) => value,
            Err(_) => {
                context.toast(
                    tt(context, "Keepalive must be between 0 and 65535 seconds"),
                    true,
                );
                return;
            }
        };
        let is_edit = editing.get_untracked();
        let client_private = if generated_public.get_untracked() == key {
            private_key.get_untracked()
        } else {
            String::new()
        };
        if !is_edit
            && !client_private.is_empty()
            && (text(&sent, "client_endpoint").trim().is_empty()
                || (sent["tunnel"] == "split" && text(&sent, "split").trim().is_empty()))
        {
            context.toast(
                tt(
                    context,
                    "Enter the server endpoint and split CIDRs before creating this client",
                ),
                true,
            );
            return;
        }
        if !is_edit && enrolled_key.get_untracked() == key {
            prepare_export(
                &sent,
                &enrolled_peer.get_untracked(),
                &client_private,
                &untrack(|| with_wireguard(status, Clone::clone)),
            );
            return;
        }
        let draft_gen = generation.get_untracked();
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
        let server = untrack(|| with_wireguard(status, Clone::clone));
        let field = |name| text(&sent, name).trim().to_string();
        let payload = json!(WireGuardPeerRequest {
            public_key: key.clone(),
            name: field("name"),
            allowed_ips: field("allowed_ips"),
            endpoint: field("endpoint"),
            persistent_keepalive: Some(keepalive),
        });
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let path = if is_edit {
                format!("/api/v1/admin/network/wireguard/peers/{}", encode(&key))
            } else {
                "/api/v1/admin/network/wireguard/peers".into()
            };
            let result = ApiClient
                .request_typed::<WireGuardPeerChange>(
                    &path,
                    if is_edit { "PUT" } else { "POST" },
                    Some(&payload),
                )
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(change) => {
                    status.refresh();
                    context.toast(
                        tt(context, or_text(&change.message, "WireGuard peer saved")),
                        false,
                    );
                    if generation.try_get_untracked() != Some(draft_gen) {
                        return;
                    }
                    if !is_edit && create.get_untracked() && !client_private.is_empty() {
                        enrolled_key.set(key.clone());
                        if let Some(peer) = change.peer.filter(|peer| peer.public_key == key) {
                            prepare_export(&sent, &peer, &client_private, &server);
                            enrolled_peer.set(peer);
                        } else {
                            context.toast(tt(context, "Peer saved, but the returned peer identity could not be verified. Keep this view open and refresh before retrying."),true);
                        }
                    } else {
                        editing.set(false);
                        create.set(false);
                    }
                    form.update(|d| {
                        let _ = d.acknowledge_saved(&sent, sent.clone());
                    });
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    let remove = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        let key = selected.with_untracked(|peer| peer.public_key.clone());
        if key.is_empty() {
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
                .delete_typed::<WireGuardPeerChange>(
                    &format!("/api/v1/admin/network/wireguard/peers/{}", encode(&key)),
                    None,
                )
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    if revoke.try_get_untracked().is_some() {
                        revoke.set(false);
                        editing.set(false);
                        status.refresh();
                    }
                    context.toast(tt(context, "WireGuard peer revoked"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    });
    let peer_query = RwSignal::new(String::new());
    let peer_status_filter = RwSignal::new(None::<LinkState>);
    // The column and whether it is descending. `None` is the default order.
    let peer_sort = RwSignal::new(None::<(PeerColumn, bool)>);
    let peer_focused_key = RwSignal::new(None::<String>);
    let peer_table = NodeRef::<leptos::html::Table>::new();
    let peer_tbody = NodeRef::<leptos::html::Tbody>::new();
    let table_engagement = use_table_engagement(peer_table, peer_tbody);

    Effect::new(move |_| {
        context.server_epoch.track();
        peer_query.set(String::new());
        peer_status_filter.set(None);
        peer_sort.set(None);
        peer_focused_key.set(None);
        table_engagement.reset();
    });

    let all_peer_rows = Memo::new(move |_| {
        let now = now_ms();
        let source = with_wireguard(status, |wg| wg.peers.clone());
        let mut peers: Vec<(String, WireGuardPeer)> =
            wg_peer_row_keys(&source).into_iter().zip(source).collect();
        peers.sort_by_key(|(_, peer)| wg_peer_sort_key(peer, now));
        peers
            .into_iter()
            .map(|(row_key, peer)| (row_key, PeerRow::new(context, peer, now)))
            .collect::<Vec<_>>()
    });

    let peer_counts = Memo::new(move |_| {
        all_peer_rows.with(|rows| {
            let total = rows.len();
            let mut connected = 0usize;
            let mut idle = 0usize;
            let mut never = 0usize;
            for (_, row) in rows {
                match row.link_state {
                    LinkState::Connected => connected += 1,
                    LinkState::Idle => idle += 1,
                    LinkState::Never => never += 1,
                }
            }
            (total, connected, idle, never)
        })
    });

    let filtered_peer_rows = Memo::new(move |_| {
        let query = peer_query.get();
        let status_filter = peer_status_filter.get();
        let live_only_label = tt(context, "Live only");
        let mut rows: Vec<(String, PeerRow)> = all_peer_rows.with(|all| {
            all.iter()
                .filter(|(_, row)| {
                    status_filter.is_none_or(|wanted| row.link_state == wanted)
                        && wg_peer_matches_query(row, &query, &live_only_label)
                })
                .cloned()
                .collect()
        });
        if let Some((column, descending)) = peer_sort.get() {
            rows.sort_by(|(_, a), (_, b)| {
                let order = a.compare(b, column);
                if descending {
                    order.reverse()
                } else {
                    order
                }
            });
        }
        rows
    });

    let live_peer_keys = Memo::new(move |_| {
        filtered_peer_rows.with(|rows| rows.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>())
    });

    // Every key still in the unfiltered data, so a row that stops matching the
    // status filter or query stays held while the table is engaged.
    let present_peer_keys = Memo::new(move |_| {
        all_peer_rows.with(|rows| rows.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>())
    });

    let peer_order_reset = Memo::new(move |_| {
        (
            peer_query.get(),
            peer_status_filter.get(),
            peer_sort.get(),
            context.server_epoch.get(),
        )
    });

    let held_peer_keys = use_held_order(
        live_peer_keys.into(),
        present_peer_keys.into(),
        table_engagement.engaged,
        peer_order_reset,
    );
    table_engagement.watch_keys(held_peer_keys);

    // Looked up in the unfiltered rows: a held row may not match the filter.
    let peer_rows_map = Memo::new(move |_| {
        all_peer_rows.with(|rows| {
            rows.iter()
                .map(|(key, peer)| (key.clone(), peer.clone()))
                .collect::<std::collections::HashMap<String, PeerRow>>()
        })
    });

    let held_row_indices = Memo::new(move |_| {
        held_peer_keys.with(|keys| {
            keys.iter()
                .enumerate()
                .map(|(idx, key)| (key.clone(), idx))
                .collect::<std::collections::HashMap<String, usize>>()
        })
    });

    let effective_focused_key = Memo::new(move |_| {
        held_peer_keys.with(|keys| {
            if keys.is_empty() {
                return None;
            }
            if let Some(current) = peer_focused_key.get() {
                if keys.iter().any(|k| k == &current) {
                    return Some(current);
                }
            }
            keys.first().cloned()
        })
    });

    Effect::new(move |_| {
        let valid_key = effective_focused_key.get();
        if peer_focused_key.get_untracked() != valid_key {
            peer_focused_key.set(valid_key);
        }
    });

    let open_edit = move |peer: WireGuardPeer| {
        if busy.get_untracked() {
            return;
        }
        let mut value = untrack(|| with_wireguard(status, peer_form));
        value["name"] = json!(peer.name);
        value["public_key"] = json!(peer.public_key);
        value["allowed_ips"] = json!(peer.allowed_ips);
        value["endpoint"] = json!(peer.endpoint);
        value["keepalive"] = json!(peer.persistent_keepalive.to_string());
        form.update(|d| d.mark_saved(value));
        selected.set(peer);
        editing.set(true);
    };

    let open_revoke = move |peer: WireGuardPeer| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Network)
        {
            return;
        }
        selected.set(peer);
        revoke.set(true);
    };

    let runner_down = Memo::new(move |_| status.data.with(is_runner_unavailable));
    let wg_total_traffic =
        Memo::new(move |_| with_wireguard(status, |wg| wg_total_traffic_bytes(&wg.peers)));

    let toggle_sort = move |column: PeerColumn| {
        peer_sort.update(|sort| {
            let descending = matches!(sort, Some((current, false)) if *current == column);
            *sort = Some((column, descending));
        });
    };

    let sort_aria = move |column: PeerColumn| match peer_sort.get() {
        Some((current, true)) if current == column => "descending",
        Some((current, false)) if current == column => "ascending",
        _ => "none",
    };

    let sort_glyph = move |column: PeerColumn| wg_sort_glyph(peer_sort.get(), column);

    view! {
        <div class="min-w-0 max-w-full">
        <section class="af-v2-section min-w-0 max-w-full">
            <div class="af-v2-section-head">
                <h3>{move || tt(context, "WireGuard")}</h3>
                {move || {
                    if runner_down.get() {
                        view! {
                            <span class="af-v2-chip af-net-status-chip">
                                {tt(context, "Unavailable")}
                            </span>
                        }
                        .into_any()
                    } else {
                        let (label, tone) =
                            with_wireguard(status, |wg| wireguard_state_v2_meta(&wg.state));
                        view! {
                            <span class="af-v2-chip af-net-status-chip" data-tone=tone>
                                <span
                                    class="af-v2-dot"
                                    data-tone=tone.unwrap_or("idle")
                                    aria-hidden="true"
                                ></span>
                                <span>{tt(context, label)}</span>
                            </span>
                        }
                        .into_any()
                    }
                }}
                <div class="af-v2-section-actions">
                    <ProviderControl provider="wireguard" status />
                    <button
                        type="button"
                        class="af-btn-primary"
                        disabled=move || {
                            busy.get()
                                || runner_down.get()
                                || with_wireguard(status, |wg| wg.state != WireGuardState::Running)
                                || !context.can_write_area(crate::state::PeerArea::Network)
                        }
                        title=move || {
                            if let Some(reason) = context
                                .area_block_reason(crate::state::PeerArea::Network, true)
                            {
                                reason
                            } else if runner_down.get() {
                                tt(context, "Privileged VPN runner is unavailable.")
                            } else {
                                String::new()
                            }
                        }
                        on:click=move |_| {
                            if runner_down.get_untracked() {
                                return;
                            }
                            editing.set(false);
                            form.update(|d| d.mark_saved(untrack(|| with_wireguard(status, peer_form))));
                            private_key.set(String::new());
                            generated_public.set(String::new());
                            generation.update(|g| *g += 1);
                            create.set(true);
                        }
                    >
                        <Icon name=IconName::Plus />
                        <span>{move || tt(context, "Create Peer")}</span>
                    </button>
                </div>
            </div>
            <Show when=move || {
                status.data.with(|status| {
                    status
                        .as_ref()
                        .is_some_and(|status| has_own_error(status, &status.wireguard.error))
                })
            }>
                <div role="alert" class="af-v2-callout" data-tone="bad">
                    <Icon name=IconName::CircleAlert />
                    <div class="af-v2-callout-body">
                        {move || with_wireguard(status, |wg| wg.error.clone())}
                    </div>
                </div>
            </Show>
            <div class="af-v2-panel">
                <dl class="af-v2-facts" data-cols="4">
                    <div class="af-v2-fact">
                        <dt class="af-v2-fact-label">{move || tt(context, "Interface")}</dt>
                        <dd class="af-v2-fact-value">
                            {move || {
                                if runner_down.get() {
                                    return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                }
                                let iface = with_wireguard(status, |wg| wg.interface.clone());
                                if iface.trim().is_empty() {
                                    view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                } else {
                                    let iface_title = iface.clone();
                                    view! { <span class="af-v2-mono" title=iface_title>{iface}</span> }.into_any()
                                }
                            }}
                        </dd>
                    </div>
                    <div class="af-v2-fact">
                        <dt class="af-v2-fact-label">{move || tt(context, "Listen port")}</dt>
                        <dd class="af-v2-fact-value tabular-nums">
                            {move || {
                                if runner_down.get() {
                                    fmt_or_dash("")
                                } else {
                                    tt(context, &with_wireguard(status, wireguard_listen))
                                }
                            }}
                        </dd>
                    </div>
                    <div class="af-v2-fact">
                        <dt class="af-v2-fact-label">{move || tt(context, "Addresses")}</dt>
                        <dd class="af-v2-fact-value">
                            {move || {
                                if runner_down.get() {
                                    return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                }
                                let joined = with_wireguard(status, |wg| wg.address.join(", "));
                                if joined.is_empty() {
                                    return view! { <span>{tt(context, "None assigned")}</span> }.into_any();
                                }
                                let joined_title = joined.clone();
                                view! {
                                    <span class="af-v2-mono af-net-wg-addresses" title=joined_title>
                                        {joined}
                                    </span>
                                }
                                .into_any()
                            }}
                        </dd>
                    </div>
                    <div class="af-v2-fact">
                        <dt class="af-v2-fact-label">{move || tt(context, "Next client address")}</dt>
                        <dd class="af-v2-fact-value">
                            {move || {
                                if runner_down.get() {
                                    return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                }
                                let next_ip = with_wireguard(status, |wg| wg.next_ip.clone())
                                    .flatten()
                                    .unwrap_or_default();
                                if next_ip.trim().is_empty() {
                                    view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                } else {
                                    let next_ip_title = next_ip.clone();
                                    view! { <span class="af-v2-mono" title=next_ip_title>{next_ip}</span> }.into_any()
                                }
                            }}
                        </dd>
                    </div>
                </dl>
                <dl
                    class="af-v2-facts"
                    data-cols=move || {
                        if runner_down.get() || wg_total_traffic.get().is_some() {
                            "4"
                        } else {
                            "3"
                        }
                    }
                >
                    <div class="af-v2-fact af-v2-fact--wide">
                        <dt class="af-v2-fact-label">{move || tt(context, "Public key")}</dt>
                        <dd class="af-v2-fact-value">
                            {move || {
                                if runner_down.get() {
                                    return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                                }
                                let key = with_wireguard(status, |wg| wg.public_key.clone());
                                if key.trim().is_empty() {
                                    view! {
                                        <span>{tt(context, "Not generated")}</span>
                                    }
                                    .into_any()
                                } else {
                                    let key_title = key.clone();
                                    view! {
                                        <span class="af-v2-mono" title=key_title>{key}</span>
                                    }
                                    .into_any()
                                }
                            }}
                            <Show when=move || {
                                !runner_down.get()
                                    && with_wireguard(status, |wg| !wg.public_key.trim().is_empty())
                            }>
                                <button
                                    type="button"
                                    class="af-v2-icon-btn af-v2-icon-btn--sm"
                                    aria-label=move || tt(context, "Copy")
                                    title=move || tt(context, "Copy")
                                    on:click=move |_| {
                                        let key = untrack(|| {
                                            with_wireguard(status, |wg| wg.public_key.clone())
                                        });
                                        copy_to_clipboard(context, key);
                                    }
                                >
                                    <Icon name=IconName::Copy />
                                </button>
                            </Show>
                        </dd>
                    </div>
                    <div class="af-v2-fact">
                        <dt class="af-v2-fact-label">{move || tt(context, "Daemon")}</dt>
                        <dd class="af-v2-fact-value">
                            {move || {
                                if runner_down.get() {
                                    view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                } else {
                                    let (label, tone) = with_wireguard(status, |wg| {
                                        service_state_v2_meta(&wg.service_state)
                                    });
                                    view! {
                                        <span class="af-v2-status" data-tone=tone>
                                            <span
                                                class="af-v2-dot"
                                                data-tone=tone
                                                aria-hidden="true"
                                            ></span>
                                            <span>{tt(context, label)}</span>
                                        </span>
                                    }
                                    .into_any()
                                }
                            }}
                        </dd>
                    </div>
                    <Show when=move || runner_down.get() || wg_total_traffic.get().is_some()>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">
                                {move || tt(context, "Traffic (all peers)")}
                            </dt>
                            <dd class="af-v2-fact-value tabular-nums">
                                {move || {
                                    if runner_down.get() {
                                        view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                    } else if let Some((rx, tx)) = wg_total_traffic.get() {
                                        let summary = tt_with(
                                            context,
                                            "{rx} in · {tx} out",
                                            &[
                                                ("rx", &fmt_bytes(context, rx)),
                                                ("tx", &fmt_bytes(context, tx)),
                                            ],
                                        );
                                        match summary.split_once(" · ") {
                                            Some((received, sent)) => {
                                                let received = received.to_string();
                                                let sent = sent.to_string();
                                                // The list draws the "·" only between
                                                // values that share a line.
                                                view! {
                                                    <span class="af-v2-inline-list">
                                                        <span>{received}</span>
                                                        " "
                                                        <span>{sent}</span>
                                                    </span>
                                                }
                                                .into_any()
                                            }
                                            None => view! { <span>{summary}</span> }.into_any(),
                                        }
                                    } else {
                                        view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                    }
                                }}
                            </dd>
                        </div>
                    </Show>
                </dl>
            </div>
        </section>

        <section class="af-v2-section min-w-0 max-w-full">
            <div class="af-v2-section-head">
                <h3>{move || tt(context, "Peers")}</h3>
            </div>
            <Show
                when=move || !runner_down.get() || !all_peer_rows.with(Vec::is_empty)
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
                <div class="af-v2-panel">
                    <Show when=move || !all_peer_rows.with(Vec::is_empty)>
                        <div class="af-v2-toolbar">
                            <div class="af-v2-input-wrap af-net-toolbar-search">
                                <Icon name=IconName::Search />
                                <input
                                    type="search"
                                    aria-label=move || tt(context, "Filter peers")
                                    placeholder=move || tt(context, "Filter peers")
                                    prop:value=move || peer_query.get()
                                    on:input=move |event| peer_query.set(event_target_value(&event))
                                />
                            </div>
                            <div
                                role="group"
                                aria-label=move || tt(context, "Filter peers by status")
                                class="af-v2-seg af-net-wg-seg"
                            >
                                <button
                                    type="button"
                                    aria-pressed=move || peer_status_filter.get().is_none().to_string()
                                    on:click=move |_| peer_status_filter.set(None)
                                >
                                    <span>{move || tt(context, "All")}</span>
                                    <span class="tabular-nums af-net-seg-count">
                                        {move || peer_counts.get().0}
                                    </span>
                                </button>
                                <button
                                    type="button"
                                    aria-pressed=move || (peer_status_filter.get() == Some(LinkState::Connected)).to_string()
                                    on:click=move |_| peer_status_filter.set(Some(LinkState::Connected))
                                >
                                    <span>{move || tt(context, "Connected")}</span>
                                    <span class="tabular-nums af-net-seg-count">
                                        {move || peer_counts.get().1}
                                    </span>
                                </button>
                                <button
                                    type="button"
                                    aria-pressed=move || (peer_status_filter.get() == Some(LinkState::Idle)).to_string()
                                    on:click=move |_| peer_status_filter.set(Some(LinkState::Idle))
                                >
                                    <span>{move || tt(context, "Idle")}</span>
                                    <span class="tabular-nums af-net-seg-count">
                                        {move || peer_counts.get().2}
                                    </span>
                                </button>
                                <button
                                    type="button"
                                    aria-pressed=move || (peer_status_filter.get() == Some(LinkState::Never)).to_string()
                                    on:click=move |_| peer_status_filter.set(Some(LinkState::Never))
                                >
                                    <span>{move || tt(context, "Never")}</span>
                                    <span class="tabular-nums af-net-seg-count">
                                        {move || peer_counts.get().3}
                                    </span>
                                </button>
                            </div>
                            <span class="af-v2-toolbar-count tabular-nums">
                                {move || {
                                    let count = held_peer_keys.with(Vec::len);
                                    if count == 1 {
                                        tt(context, "1 peer")
                                    } else {
                                        tt_with(context, "{n} peers", &[("n", &count.to_string())])
                                    }
                                }}
                            </span>
                        </div>
                    </Show>
                    <div class="af-v2-table-wrap af-v2-scroll">
                        <table
                            node_ref=peer_table
                            class="af-v2-table af-net-wg-table"
                            role="grid"
                            aria-label=move || tt(context, "WireGuard peers")
                            aria-rowcount=move || held_peer_keys.with(Vec::len) + 1
                            aria-activedescendant=move || {
                                effective_focused_key
                                    .get()
                                    .map(|key| stable_row_dom_id("af-net-wg-peer-row", &key))
                            }
                            tabindex="0"
                            on:keydown=move |event| {
                                let Some(target) = event.target() else {
                                    return;
                                };
                                let Some(table) = peer_table.get() else {
                                    return;
                                };
                                if &target != table.unchecked_ref::<web_sys::EventTarget>() {
                                    return;
                                }
                                let keys = held_peer_keys.get_untracked();
                                let len = keys.len();
                                if len == 0 {
                                    return;
                                }
                                let active_key = effective_focused_key.get_untracked();
                                let current = active_key
                                    .as_deref()
                                    .and_then(|key| keys.iter().position(|k| k == key))
                                    .unwrap_or(0);
                                let next = match event.key().as_str() {
                                    "ArrowDown" => (current + 1).min(len - 1),
                                    "ArrowUp" => current.saturating_sub(1),
                                    "Home" => 0,
                                    "End" => len - 1,
                                    "Enter" => {
                                        if event.cancelable() {
                                            event.prevent_default();
                                        }
                                        let chosen = active_key
                                            .or_else(|| keys.get(current).cloned());
                                        if let Some(peer) = chosen.and_then(|key| {
                                            peer_rows_map
                                                .with_untracked(|map| map.get(&key).map(|row| row.peer.clone()))
                                        }) {
                                            open_edit(peer);
                                        }
                                        return;
                                    }
                                    _ => return,
                                };
                                if event.cancelable() {
                                    event.prevent_default();
                                }
                                if let Some(next_key) = keys.get(next).cloned() {
                                    peer_focused_key.set(Some(next_key));
                                }
                            }
                        >
                            <thead>
                                <tr role="row">
                                    <th role="columnheader" scope="col" aria-sort=move || sort_aria(PeerColumn::Name)>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort(PeerColumn::Name)>
                                            <span>{move || tt(context, "Peer")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph(PeerColumn::Name)}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" aria-sort=move || sort_aria(PeerColumn::Status)>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort(PeerColumn::Status)>
                                            <span>{move || tt(context, "Status")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph(PeerColumn::Status)}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-net-hide-sm af-net-wg-col-ips" aria-sort=move || sort_aria(PeerColumn::AllowedIps)>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort(PeerColumn::AllowedIps)>
                                            <span>{move || tt(context, "Client IPs")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph(PeerColumn::AllowedIps)}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-net-hide-sm af-net-wg-col-endpoint" aria-sort=move || sort_aria(PeerColumn::Endpoint)>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort(PeerColumn::Endpoint)>
                                            <span>{move || tt(context, "Cluster.colEndpoint")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph(PeerColumn::Endpoint)}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-net-hide-sm" aria-sort=move || sort_aria(PeerColumn::Handshake)>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort(PeerColumn::Handshake)>
                                            <span>{move || tt(context, "Last handshake")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph(PeerColumn::Handshake)}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-v2-num af-net-hide-sm af-net-wg-col-rx" data-align="right" aria-sort=move || sort_aria(PeerColumn::Received)>
                                        <button type="button" class="af-net-sort-btn af-net-sort-btn-num" on:click=move |_| toggle_sort(PeerColumn::Received)>
                                            <span>{move || tt(context, "Received")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph(PeerColumn::Received)}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-v2-num af-net-hide-sm af-net-wg-col-tx" data-align="right" aria-sort=move || sort_aria(PeerColumn::Sent)>
                                        <button type="button" class="af-net-sort-btn af-net-sort-btn-num" on:click=move |_| toggle_sort(PeerColumn::Sent)>
                                            <span>{move || tt(context, "Sent")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph(PeerColumn::Sent)}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-net-col-actions af-net-hide-sm">
                                        <span class="sr-only">{move || tt(context, "Actions")}</span>
                                    </th>
                                </tr>
                            </thead>
                            <tbody node_ref=peer_tbody>
                                <For
                                    each=move || held_peer_keys.get()
                                    key=|row_key| row_key.clone()
                                    children=move |row_key| {
                                        let row_dom_id =
                                            stable_row_dom_id("af-net-wg-peer-row", &row_key);
                                        let row_peer = Memo::new({
                                            let row_key = row_key.clone();
                                            move |_| {
                                                peer_rows_map.with(|map| map.get(&row_key).cloned())
                                            }
                                        });
                                        let row_index = Memo::new({
                                            let row_key = row_key.clone();
                                            move |_| {
                                                held_row_indices
                                                    .with(|map| map.get(&row_key).copied().unwrap_or(0))
                                            }
                                        });
                                        let row_identity = Memo::new(move |_| {
                                            row_peer.with(|row| {
                                                row.as_ref()
                                                    .map(|row| {
                                                        let icon = wg_peer_device_icon(&row.peer.name);
                                                        (row.label.clone(), row.unnamed(), row.live_only(), icon)
                                                    })
                                                    .unwrap_or_else(|| {
                                                        (String::new(), true, false, IconName::Laptop)
                                                    })
                                            })
                                        });
                                        let row_icon =
                                            Memo::new(move |_| row_identity.with(|(_, _, _, icon)| *icon));
                                        let row_status = Memo::new(move |_| {
                                            row_peer.with(|row| {
                                                row.as_ref()
                                                    .map(|row| {
                                                        (row.status_label.clone(), wg_status_tone(row.link_state))
                                                    })
                                                    .unwrap_or_else(|| (String::new(), "idle"))
                                            })
                                        });
                                        let row_text = move |read: fn(&PeerRow) -> &str| {
                                            Memo::new(move |_| {
                                                row_peer.with(|row| {
                                                    row.as_ref()
                                                        .map(|row| read(row).to_string())
                                                        .unwrap_or_default()
                                                })
                                            })
                                        };
                                        let row_allowed_ips = row_text(|row| &row.peer.allowed_ips);
                                        let row_endpoint = row_text(|row| &row.peer.endpoint);
                                        let row_copy_key = row_text(|row| &row.peer.public_key);
                                        let row_handshake = Memo::new(move |_| {
                                            row_peer.with(|row| {
                                                row.as_ref()
                                                    .map(|row| {
                                                        (
                                                            row.handshake_secs.is_none(),
                                                            row.handshake_age.clone(),
                                                        )
                                                    })
                                                    .unwrap_or((true, String::new()))
                                            })
                                        });
                                        let row_counter = move |read: fn(&PeerRow) -> &str| {
                                            Memo::new(move |_| {
                                                row_peer.with(|row| {
                                                    fmt_wg_counter(context, row.as_ref().map_or("", read))
                                                })
                                            })
                                        };
                                        let row_rx = row_counter(|row| &row.peer.transfer_rx);
                                        let row_tx = row_counter(|row| &row.peer.transfer_tx);
                                        let row_actions_label = Signal::derive(move || {
                                            format!(
                                                "{} · {}",
                                                tt(context, "Common.moreActions"),
                                                row_identity.with(|(label, _, _, _)| label.clone())
                                            )
                                        });
                                        let row_key_selected = row_key.clone();
                                        let row_key_click = row_key.clone();
                                        view! {
                                            <tr
                                                role="row"
                                                id=row_dom_id
                                                aria-rowindex=move || row_index.get() + 2
                                                aria-selected=move || {
                                                    (effective_focused_key.get().as_deref()
                                                        == Some(row_key_selected.as_str()))
                                                    .to_string()
                                                }
                                                class="af-net-wg-row"
                                                on:click=move |_| {
                                                    if let Some(row) = row_peer.get_untracked() {
                                                        peer_focused_key
                                                            .set(Some(row_key_click.clone()));
                                                        open_edit(row.peer);
                                                    }
                                                }
                                            >
                                                <td role="gridcell">
                                                    <span class="af-v2-name">
                                                        {move || view! { <Icon name=row_icon.get() /> }}
                                                        <span class=move || {
                                                            if row_identity.with(|(_, unnamed, _, _)| *unnamed) {
                                                                "af-v2-muted truncate"
                                                            } else {
                                                                "truncate"
                                                            }
                                                        }>
                                                            {move || {
                                                                row_identity.with(|(label, _, _, _)| label.clone())
                                                            }}
                                                        </span>
                                                        <Show when=move || {
                                                            row_identity.with(|(_, _, live_only, _)| *live_only)
                                                        }>
                                                            <span class="af-v2-chip af-v2-chip--xs">
                                                                {move || tt(context, "Live only")}
                                                            </span>
                                                        </Show>
                                                    </span>
                                                </td>
                                                <td role="gridcell">
                                                    <span
                                                        class="af-v2-status"
                                                        data-tone=move || {
                                                            row_status.with(|(_, tone)| *tone)
                                                        }
                                                    >
                                                        <span
                                                            class="af-v2-dot"
                                                            data-tone=move || {
                                                                row_status.with(|(_, tone)| *tone)
                                                            }
                                                            aria-hidden="true"
                                                        ></span>
                                                        <span>
                                                            {move || {
                                                                row_status.with(|(label, _)| label.clone())
                                                            }}
                                                        </span>
                                                    </span>
                                                </td>
                                                <td
                                                    role="gridcell"
                                                    class="af-net-hide-sm af-net-wg-col-ips"
                                                    title=move || row_allowed_ips.get()
                                                >
                                                    <span class=move || {
                                                        if row_allowed_ips.with(|s| s.trim().is_empty()) {
                                                            "af-v2-faint"
                                                        } else {
                                                            "af-v2-mono"
                                                        }
                                                    }>
                                                        {move || {
                                                            row_allowed_ips.with(|s| {
                                                                if s.trim().is_empty() {
                                                                    fmt_or_dash("")
                                                                } else {
                                                                    s.clone()
                                                                }
                                                            })
                                                        }}
                                                    </span>
                                                </td>
                                                <td
                                                    role="gridcell"
                                                    class="af-net-hide-sm af-net-wg-col-endpoint"
                                                    title=move || row_endpoint.get()
                                                >
                                                    <span class=move || {
                                                        if row_endpoint.with(|s| s.trim().is_empty()) {
                                                            "af-v2-faint"
                                                        } else {
                                                            "af-v2-mono"
                                                        }
                                                    }>
                                                        {move || {
                                                            row_endpoint.with(|s| {
                                                                if s.trim().is_empty() {
                                                                    fmt_or_dash("")
                                                                } else {
                                                                    s.clone()
                                                                }
                                                            })
                                                        }}
                                                    </span>
                                                </td>
                                                <td role="gridcell" class="af-net-hide-sm">
                                                    <span class=move || {
                                                        if row_handshake.with(|(never, _)| *never) {
                                                            "af-v2-faint"
                                                        } else {
                                                            "tabular-nums"
                                                        }
                                                    }>
                                                        {move || {
                                                            row_handshake.with(|(_, age)| age.clone())
                                                        }}
                                                    </span>
                                                </td>
                                                <td
                                                    role="gridcell"
                                                    class="af-v2-num af-net-hide-sm af-net-wg-col-rx"
                                                    data-align="right"
                                                >
                                                    {move || row_rx.get()}
                                                </td>
                                                <td
                                                    role="gridcell"
                                                    class="af-v2-num af-net-hide-sm af-net-wg-col-tx"
                                                    data-align="right"
                                                >
                                                    {move || row_tx.get()}
                                                </td>
                                                <td
                                                    role="gridcell"
                                                    class="af-net-col-actions af-net-hide-sm"
                                                    on:click=move |event| event.stop_propagation()
                                                >
                                                    <ActionMenu label=row_actions_label>
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            on:click=move |_| {
                                                                if let Some(row) =
                                                                    row_peer.get_untracked()
                                                                {
                                                                    open_edit(row.peer);
                                                                }
                                                            }
                                                        >
                                                            <Icon name=IconName::Pencil />
                                                            <span>{move || tt(context, "Edit peer")}</span>
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            disabled=move || {
                                                                row_copy_key
                                                                    .with(|k| k.trim().is_empty())
                                                            }
                                                            on:click=move |_| {
                                                                copy_to_clipboard(
                                                                    context,
                                                                    row_copy_key.get_untracked(),
                                                                );
                                                            }
                                                        >
                                                            <Icon name=IconName::Copy />
                                                            <span>
                                                                {move || {
                                                                    tt(context, "Cluster.copyPubkey")
                                                                }}
                                                            </span>
                                                        </button>
                                                        <hr class="af-v2-divider" />
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            data-tone="danger"
                                                            disabled=move || {
                                                                busy.get()
                                                                    || runner_down.get()
                                                                    || !context.can_write_area(
                                                                        crate::state::PeerArea::Network,
                                                                    )
                                                            }
                                                            title=move || {
                                                                if let Some(reason) = context
                                                                    .area_block_reason(
                                                                        crate::state::PeerArea::Network,
                                                                        true,
                                                                    )
                                                                {
                                                                    reason
                                                                } else if runner_down.get() {
                                                                    tt(
                                                                        context,
                                                                        "Privileged VPN runner is unavailable.",
                                                                    )
                                                                } else {
                                                                    String::new()
                                                                }
                                                            }
                                                            on:click=move |_| {
                                                                if let Some(row) =
                                                                    row_peer.get_untracked()
                                                                {
                                                                    open_revoke(row.peer);
                                                                }
                                                            }
                                                        >
                                                            <Icon name=IconName::Trash />
                                                            <span>{move || tt(context, "Revoke Peer")}</span>
                                                        </button>
                                                    </ActionMenu>
                                                </td>
                                            </tr>
                                        }
                                    }
                                />
                            </tbody>
                        </table>
                    </div>
                    <Show when=move || held_peer_keys.with(Vec::is_empty)>
                        <div class="af-v2-empty">
                            {move || {
                                if all_peer_rows.with(Vec::is_empty) {
                                    tt(context, "Grid.noRows")
                                } else {
                                    tt(context, "Grid.noMatchingRows")
                                }
                            }}
                        </div>
                    </Show>
                    <Show when=move || !held_peer_keys.with(Vec::is_empty)>
                        <div class="af-v2-table-foot af-net-wg-foot">
                            {move || {
                                let template =
                                    tt(context, "Use {arrows} and {enter} to open a peer");
                                render_kbd_hint(&template)
                            }}
                        </div>
                    </Show>
                </div>
            </Show>
        </section>
        <Modal open=create title="Create WireGuard peer">
            <div class="grid sm:grid-cols-2 gap-3">
                <DraftInput draft=form field="name" label="Peer name" />
                <label class="block min-w-0">
                    <span class="block text-xs text-slate-400 mb-1.5">
                        {move || tt(context, "Client public key")}
                    </span>
                    <input
                        class="af-input w-full min-w-0 af-net-key-field"
                        spellcheck="false"
                        disabled=move || busy.get() || !enrolled_key.get().is_empty()
                        prop:value=move || text(&draft_value(form), "public_key")
                        on:input=move |event| {
                            generation.update(|g| *g += 1);
                            private_key.set(String::new());
                            generated_public.set(String::new());
                            edit(form, "public_key", json!(event_target_value(&event)));
                        }
                    />
                </label>
                <DraftInput
                    draft=form
                    field="allowed_ips"
                    label="Assigned client address"
                    placeholder="Leave empty for allocation"
                />
                <DraftInput draft=form field="endpoint" label="Peer endpoint (optional)" />
                <DraftInput
                    draft=form
                    field="keepalive"
                    label="Persistent keepalive (seconds)"
                    kind="number"
                />
                <DraftInput
                    draft=form
                    field="client_endpoint"
                    label="Public server endpoint"
                    placeholder="vpn.example.com:51820"
                />
                <DraftInput draft=form field="dns" label="Client DNS resolvers" />
                <DraftSelect
                    draft=form
                    field="tunnel"
                    label="Tunnel mode"
                    options=vec![("full_ipv4", "Full tunnel (IPv4)"), ("split", "Split tunnel")]
                />
                <Show when=move || draft_value(form)["tunnel"] == "split">
                    <DraftInput
                        draft=form
                        field="split"
                        label="Split tunnel allowed CIDRs"
                        placeholder="10.66.66.0/24"
                    />
                </Show>
            </div>
            <div role="note" class="af-v2-callout my-4" data-tone="warn">
                <Icon name=IconName::TriangleAlert />
                <div class="af-v2-callout-body">
                    {move || tt(
                        context,
                        "Generated private keys stay in this browser view. Download the configuration or scan the QR code after enrollment; it cannot be retrieved later.",
                    )}
                </div>
            </div>
            <div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
                <div class="af-actions">
                    <button
                        type="button"
                        class="af-btn"
                        disabled=move || {
                            busy.get()
                                || !enrolled_key.get().is_empty()
                                || !context.can_write_area(crate::state::PeerArea::Network)
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Network, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| generate()
                    >
                        {move || tt(context, "Generate client keypair")}
                    </button>
                </div>
                <div class="af-actions af-actions-end">
                    <button
                        type="button"
                        class="af-btn"
                        data-variant="ghost"
                        disabled=move || busy.get()
                        on:click=move |_| create.set(false)
                    >
                        {move || tt(context, "Cancel")}
                    </button>
                    <button
                        type="button"
                        class="af-btn-primary"
                        disabled=move || {
                            busy.get() || !context.can_write_area(crate::state::PeerArea::Network)
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Network, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| save()
                    >
                        {move || tt(context, if enrolled_key.get().is_empty() {
                                "Enroll peer"
                            } else {
                                "Retry client export"
                            })}
                    </button>
                </div>
            </div>
        </Modal>
        <Modal open=editing title="Edit WireGuard peer">
            <div class="mb-4 min-w-0">
                <p class="af-v2-fact-label">{move || tt(context, "Public key")}</p>
                <div class="af-v2-keyfield">
                    <code class="af-v2-mono af-v2-pubkey-code">
                        {move || selected.with(|peer| peer.public_key.clone())}
                    </code>
                    <Show when=move || {
                        !selected.with(|peer| peer.public_key.trim().is_empty())
                    }>
                        <button
                            type="button"
                            class="af-v2-icon-btn af-v2-icon-btn--sm"
                            aria-label=move || tt(context, "Cluster.copyPubkey")
                            title=move || tt(context, "Cluster.copyPubkey")
                            on:click=move |_| {
                                let key = selected.with_untracked(|peer| peer.public_key.clone());
                                copy_to_clipboard(context, key);
                            }
                        >
                            <Icon name=IconName::Copy />
                        </button>
                    </Show>
                </div>
            </div>
            <div class="grid sm:grid-cols-2 gap-3">
                <DraftInput draft=form field="name" label="Peer name" />
                <DraftInput draft=form field="allowed_ips" label="Client addresses" />
                <DraftInput draft=form field="endpoint" label="Peer endpoint" />
                <DraftInput
                    draft=form
                    field="keepalive"
                    label="Persistent keepalive (seconds)"
                    kind="number"
                />
            </div>
            <div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 mt-5">
                <div class="af-actions">
                    <button
                        type="button"
                        class="af-btn"
                        data-tone="danger"
                        disabled=move || {
                            busy.get() || !context.can_write_area(crate::state::PeerArea::Network)
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Network, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| revoke.set(true)
                    >
                        {move || tt(context, "Revoke Peer")}
                    </button>
                </div>
                <div class="af-actions af-actions-end">
                    // A clean dialog form says nothing: the disabled primary is enough.
                    // The live region stays mounted (off-screen) so edits are announced.
                    <span
                        role="status"
                        class="text-xs text-slate-400 basis-full text-end me-3 sm:basis-auto sm:me-2"
                        class:sr-only=move || !form.with(FormDraft::is_dirty)
                    >
                        {move || {
                            form.with(FormDraft::is_dirty)
                                .then(|| tt(context, "Common.unsavedChanges"))
                        }}
                    </span>
                    <button
                        type="button"
                        class="af-btn"
                        data-variant="ghost"
                        on:click=move |_| editing.set(false)
                    >
                        {move || tt(context, "Cancel")}
                    </button>
                    <button
                        type="button"
                        class="af-btn-primary"
                        disabled=move || {
                            busy.get()
                                || !form.with(FormDraft::is_dirty)
                                || !context.can_write_area(crate::state::PeerArea::Network)
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Network, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| save()
                    >
                        {move || tt(context, if busy.get() { "Common.saving" } else { "Update peer" })}
                    </button>
                </div>
            </div>
        </Modal>
        <Modal open=export_open title="One-time WireGuard client configuration">
            <div role="note" class="af-v2-callout mb-4" data-tone="warn">
                <Icon name=IconName::TriangleAlert />
                <div class="af-v2-callout-body">
                    {move || tt(
                        context,
                        "Save this configuration securely. Closing the dialog clears its private key from this view.",
                    )}
                </div>
            </div>
            <div class="af-net-qr-tile">
                <QrCodeSvg
                    payload=Signal::derive(move || exported.get())
                    label="WireGuard client configuration QR code"
                />
            </div>
            <pre class="af-code af-net-config-pre p-3 text-xs whitespace-pre-wrap break-all max-h-72 overflow-auto my-4">
                {move || exported.get()}
            </pre>
            <div class="af-actions af-actions-end">
                <button
                    type="button"
                    class="af-btn-primary"
                    on:click=move |_| {
                        if let Err(error) = download_text(
                            &exported.get_untracked(),
                            &filename.get_untracked(),
                            "text/plain",
                        ) {
                            context.toast(tt(context, &error), true);
                        }
                    }
                >
                    {move || tt(context, "Download .conf")}
                </button>
            </div>
        </Modal>
        <ConfirmDialog
            open=revoke
            title=Signal::derive(move || {
                selected.with(|peer| match wg_revoke_peer_label(peer) {
                    Some(peer) => {
                        tt_with(context, "Revoke WireGuard peer {peer}?", &[("peer", &peer)])
                    }
                    None => tt(context, "Revoke this WireGuard peer?"),
                })
            })
            message=Signal::derive(move || {
                selected.with(|peer| match wg_revoke_peer_label(peer) {
                    Some(peer) => tt_with(
                        context,
                        "{peer} will immediately lose VPN access and its persistent configuration will be removed.",
                        &[("peer", &peer)],
                    ),
                    None => tt(
                        context,
                        "The selected peer will immediately lose VPN access and its persistent configuration will be removed.",
                    ),
                })
            })
            confirm_label="Revoke Peer"
            busy
            danger=true
            on_confirm=remove
        />
        </div>
    }
}
