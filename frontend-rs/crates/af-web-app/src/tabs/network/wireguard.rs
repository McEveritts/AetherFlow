use super::*;
use crate::tabs::l10n::{fmt_bytes, ActionMenu};
use af_web_ui::{Icon, IconName};

pub(super) fn daemon_actions(service_state: &str) -> &'static [&'static str] {
    match service_state.trim().to_ascii_lowercase().as_str() {
        "active" | "activating" | "reloading" => &["restart", "stop"],
        "inactive" | "failed" | "dead" | "deactivating" => &["start"],
        // Same relative order as the running state: Restart, then Stop.
        _ => &["restart", "stop", "start"],
    }
}

pub(super) fn wireguard_state_v2_meta(state: &str) -> (&'static str, Option<&'static str>) {
    match state.trim() {
        "running" => ("Running", Some("ok")),
        "stopped" => ("Stopped", None),
        "error" => ("Error", Some("bad")),
        "not_installed" => ("Not installed", None),
        _ => ("Unknown", None),
    }
}

pub(super) fn wg_status_tone(state: LinkState) -> &'static str {
    match state {
        LinkState::Connected => "ok",
        LinkState::Idle | LinkState::Never => "idle",
    }
}

pub(super) fn wg_peer_sort_key(peer: &Value, now_ms: f64) -> (u8, bool, String, String) {
    let rank = match wg_link_state(peer, now_ms) {
        LinkState::Connected => 0,
        LinkState::Idle => 1,
        LinkState::Never => 2,
    };
    let name = text(peer, "name").trim().to_lowercase();
    let unnamed = name.is_empty();
    (rank, unnamed, name, text(peer, "public_key"))
}

pub(super) fn wg_peer_matches_query(peer: &Value, query: &str, live_only_label: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    let live_hit = peer["live_only"].as_bool() == Some(true)
        && live_only_label.to_lowercase().contains(&needle);
    live_hit
        || [
            "peer_label",
            "status_label",
            "allowed_ips",
            "endpoint",
            "handshake_age",
            "public_key",
        ]
        .iter()
        .any(|field| text(peer, field).to_lowercase().contains(&needle))
}

/// Stable row keys for peers, computed from `rows` in source (server) order so
/// that filtering and sorting never change a row's identity. A peer without a
/// public key is keyed by its name and allowed IPs; duplicates are numbered by
/// their order of appearance among equal keys.
pub(super) fn wg_peer_row_keys(rows: &[Value]) -> Vec<String> {
    let mut seen = std::collections::HashSet::with_capacity(rows.len());
    rows.iter()
        .map(|peer| {
            let pk = text(peer, "public_key");
            let trimmed = pk.trim();
            let base = if !trimmed.is_empty() {
                format!("pk:{trimmed}")
            } else {
                format!(
                    "anon:{}|{}",
                    text(peer, "name").trim(),
                    text(peer, "allowed_ips").trim()
                )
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

pub(super) fn wg_revoke_peer_label(peer: &Value) -> Option<String> {
    let name = text(peer, "name");
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return Some(trimmed.to_string());
    }
    let pk = text(peer, "public_key");
    let trimmed_pk = pk.trim();
    if !trimmed_pk.is_empty() {
        return Some(trimmed_pk.to_string());
    }
    None
}

pub(super) fn wg_sort_glyph(current: &str, descending: bool, column: &str) -> &'static str {
    if current != column {
        "↕"
    } else if descending {
        "↓"
    } else {
        "↑"
    }
}

#[component]
pub(super) fn ProviderControl(provider: &'static str, status: ApiResource) -> impl IntoView {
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
            let payload = json!({"action":command});
            let result = ApiClient
                .post(
                    &format!("/api/v1/admin/network/{provider}/service"),
                    Some(&payload),
                )
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    if confirm.try_get_untracked().is_some() {
                        confirm.set(false);
                        status.refresh();
                    }
                    context.toast(
                        tt(
                            context,
                            value["message"].as_str().unwrap_or("VPN service updated"),
                        ),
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
        let service_state = status.data.with(|v| text(&v[provider], "service_state"));
        daemon_actions(&service_state)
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
pub(super) fn WireGuardSettings(status: ApiResource) -> impl IntoView {
    let context = app();
    let form = RwSignal::new(FormDraft::new(peer_form(&Value::Null)));
    let create = RwSignal::new(false);
    let editing = RwSignal::new(false);
    let selected = RwSignal::new(Value::Null);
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
    let enrolled_peer = RwSignal::new(Value::Null);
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
        selected.set(Value::Null);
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
            enrolled_peer.set(Value::Null);
        }
        if !export_open.get() {
            exported.set(String::new());
        }
    });
    Effect::new(move |_| {
        let key = enrolled_key.get();
        if !key.is_empty() {
            if let Some(peer) = status.data.get()["wireguard"]["peers"]
                .as_array()
                .and_then(|peers| peers.iter().find(|peer| text(peer, "public_key") == key))
                .cloned()
            {
                enrolled_peer.set(peer);
            }
        }
    });
    let prepare_export =
        move |sent: &Value, peer: &Value, private: &str, server: &Value| match client_config(
            sent, peer, private, server,
        ) {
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
                .post("/api/v1/admin/network/wireguard/keygen", None)
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    if generation.try_get_untracked() != Some(draft_gen)
                        || create.try_get_untracked() != Some(true)
                    {
                        return;
                    }
                    let public = text(&value, "public_key");
                    let private = text(&value, "private_key");
                    if public.is_empty() || private.is_empty() {
                        context.toast(
                            tt(context, "The key generator returned incomplete credentials"),
                            true,
                        );
                    } else {
                        edit(form, "public_key", json!(public));
                        generated_public.set(public);
                        private_key.set(private);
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
                &status.data.get_untracked(),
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
        let server = status.data.get_untracked();
        let payload = json!({"public_key":key,"name":text(&sent,"name").trim(),"allowed_ips":text(&sent,"allowed_ips").trim(),"endpoint":text(&sent,"endpoint").trim(),"persistent_keepalive":keepalive});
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
                .request(&path, if is_edit { "PUT" } else { "POST" }, Some(&payload))
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    status.refresh();
                    context.toast(
                        tt(
                            context,
                            value["message"].as_str().unwrap_or("WireGuard peer saved"),
                        ),
                        false,
                    );
                    if generation.try_get_untracked() != Some(draft_gen) {
                        return;
                    }
                    if !is_edit && create.get_untracked() && !client_private.is_empty() {
                        enrolled_key.set(key.clone());
                        if text(&value["peer"], "public_key") != key {
                            context.toast(tt(context, "Peer saved, but the returned peer identity could not be verified. Keep this view open and refresh before retrying."),true);
                        } else {
                            enrolled_peer.set(value["peer"].clone());
                            prepare_export(&sent, &value["peer"], &client_private, &server);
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
        let key = selected.with_untracked(|v| text(v, "public_key"));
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
                .delete(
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
    let peer_status_filter = RwSignal::new("all");
    let peer_sort = RwSignal::new((String::new(), false));
    let peer_focused_key = RwSignal::new(None::<String>);
    let peer_table = NodeRef::<leptos::html::Table>::new();
    let peer_tbody = NodeRef::<leptos::html::Tbody>::new();
    let table_engagement = use_table_engagement(peer_table, peer_tbody);

    Effect::new(move |_| {
        context.server_epoch.track();
        peer_query.set(String::new());
        peer_status_filter.set("all");
        peer_sort.set((String::new(), false));
        peer_focused_key.set(None);
        table_engagement.reset();
    });

    let all_peer_rows = Memo::new(move |_| {
        let now = now_ms();
        let source = status.data.get()["wireguard"]["peers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut peers: Vec<(String, Value)> =
            wg_peer_row_keys(&source).into_iter().zip(source).collect();
        peers.sort_by_key(|(_, peer)| wg_peer_sort_key(peer, now));
        peers
            .into_iter()
            .map(|(row_key, mut peer)| {
                let raw_name = text(&peer, "name");
                let unnamed = raw_name.trim().is_empty();
                peer["unnamed"] = json!(unnamed);
                peer["peer_label"] = json!(if unnamed {
                    tt(context, "Unnamed peer")
                } else {
                    raw_name
                });
                let link_state = wg_link_state(&peer, now);
                let base_status = match link_state {
                    LinkState::Connected => tt(context, "Connected"),
                    LinkState::Idle => tt(context, "Idle"),
                    LinkState::Never => tt(context, "Never connected"),
                };
                let link_key = match link_state {
                    LinkState::Connected => "connected",
                    LinkState::Idle => "idle",
                    LinkState::Never => "never",
                };
                let live_only = peer.get("persistent").and_then(Value::as_bool) == Some(false);
                peer["link_state"] = json!(link_key);
                peer["live_only"] = json!(live_only);
                peer["status_label"] = json!(base_status);
                peer["status_tone"] = json!(wg_status_tone(link_state));
                let handshake_secs = age_secs(&peer["latest_handshake"], now);
                peer["handshake_secs"] = match handshake_secs {
                    Some(secs) => json!(secs),
                    None => Value::Null,
                };
                peer["handshake_age"] = json!(match handshake_secs {
                    Some(secs) => relative_age(context, secs),
                    None => tt(context, "Never"),
                });
                // Counters arrive as numbers or digit strings; keep numeric values for sorting.
                for (field, display) in [("transfer_rx", "rx"), ("transfer_tx", "tx")] {
                    let raw = text(&peer, field);
                    peer[display] = match raw.trim().parse::<f64>() {
                        Ok(count) if count.is_finite() && count >= 0.0 => json!(count),
                        _ if raw.trim().is_empty() => Value::Null,
                        _ => json!(raw),
                    };
                }
                (row_key, peer)
            })
            .collect::<Vec<_>>()
    });

    let peer_counts = Memo::new(move |_| {
        all_peer_rows.with(|rows| {
            let total = rows.len();
            let mut connected = 0usize;
            let mut idle = 0usize;
            let mut never = 0usize;
            for (_, row) in rows {
                match row["link_state"].as_str() {
                    Some("connected") => connected += 1,
                    Some("idle") => idle += 1,
                    _ => never += 1,
                }
            }
            (total, connected, idle, never)
        })
    });

    let filtered_peer_rows = Memo::new(move |_| {
        let query = peer_query.get();
        let status_filter = peer_status_filter.get();
        let (sort_key, descending) = peer_sort.get();
        let live_only_label = tt(context, "Live only");
        let mut rows: Vec<(String, Value)> = all_peer_rows.with(|all| {
            all.iter()
                .filter(|(_, peer)| {
                    if status_filter != "all" && peer["link_state"].as_str() != Some(status_filter)
                    {
                        return false;
                    }
                    wg_peer_matches_query(peer, &query, &live_only_label)
                })
                .cloned()
                .collect()
        });
        if !sort_key.is_empty() {
            rows.sort_by(|(_, a), (_, b)| {
                let order = match sort_key.as_str() {
                    "rx" | "tx" => a[&sort_key]
                        .as_f64()
                        .unwrap_or(-1.0)
                        .total_cmp(&b[&sort_key].as_f64().unwrap_or(-1.0)),
                    "handshake_age" => a["handshake_secs"]
                        .as_f64()
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&b["handshake_secs"].as_f64().unwrap_or(f64::INFINITY)),
                    _ => text(a, &sort_key)
                        .to_lowercase()
                        .cmp(&text(b, &sort_key).to_lowercase()),
                };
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
                .collect::<std::collections::HashMap<String, Value>>()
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

    let open_edit = move |peer: Value| {
        if busy.get_untracked() {
            return;
        }
        let mut value = peer_form(&status.data.get_untracked());
        for field in ["name", "public_key", "allowed_ips", "endpoint"] {
            value[field] = json!(text(&peer, field));
        }
        value["keepalive"] = json!(peer["persistent_keepalive"]
            .as_u64()
            .unwrap_or(25)
            .to_string());
        form.update(|d| d.mark_saved(value));
        selected.set(peer);
        editing.set(true);
    };

    let open_revoke = move |peer: Value| {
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
    let wg_total_traffic = Memo::new(move |_| {
        status.data.with(|v| {
            v["wireguard"]["peers"]
                .as_array()
                .and_then(|peers| wg_total_traffic_bytes(peers))
        })
    });

    let toggle_sort = move |column: &'static str| {
        peer_sort.update(|(current, descending)| {
            if current == column {
                *descending = !*descending;
            } else {
                *current = column.to_string();
                *descending = false;
            }
        });
    };

    let sort_aria = move |column: &'static str| {
        let (current, descending) = peer_sort.get();
        if current != column {
            "none"
        } else if descending {
            "descending"
        } else {
            "ascending"
        }
    };

    let sort_glyph = move |column: &'static str| {
        let (current, descending) = peer_sort.get();
        wg_sort_glyph(&current, descending, column)
    };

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
                        let state = status.data.with(|v| text(&v["wireguard"], "state"));
                        let (label, tone) = wireguard_state_v2_meta(&state);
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
                                || status.data.with(|v| text(&v["wireguard"], "state") != "running")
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
                            form.update(|d| d.mark_saved(peer_form(&status.data.get_untracked())));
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
                status.data.with(|v| {
                    let err = text(&v["wireguard"], "error");
                    let runner_down = is_runner_unavailable(v);
                    let runner_err = runner_unavailable_message(v);
                    !err.trim().is_empty() && (!runner_down || err.trim() != runner_err.trim())
                })
            }>
                <div role="alert" class="af-v2-callout" data-tone="bad">
                    <Icon name=IconName::CircleAlert />
                    <div class="af-v2-callout-body">
                        {move || status.data.with(|v| text(&v["wireguard"], "error"))}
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
                                let iface = status.data.with(|v| text(&v["wireguard"], "interface"));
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
                                    status.data.with(|v| tt(context, &wireguard_listen(&v["wireguard"])))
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
                                let addrs = status.data.with(|v| wireguard_address_items(&v["wireguard"]));
                                if addrs.is_empty() {
                                    return view! { <span>{tt(context, "None assigned")}</span> }.into_any();
                                }
                                let joined = addrs.join(", ");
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
                                let next_ip = status.data.with(|v| text(&v["wireguard"], "next_ip"));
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
                                let key = status.data.with(|v| text(&v["wireguard"], "public_key"));
                                if key.trim().is_empty() {
                                    view! {
                                        <span>{tt(context, &wireguard_public_key(&Value::Null))}</span>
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
                                    && status
                                        .data
                                        .with(|v| !text(&v["wireguard"], "public_key").trim().is_empty())
                            }>
                                <button
                                    type="button"
                                    class="af-v2-icon-btn af-v2-icon-btn--sm"
                                    aria-label=move || tt(context, "Copy")
                                    title=move || tt(context, "Copy")
                                    on:click=move |_| {
                                        let key = status
                                            .data
                                            .with_untracked(|v| text(&v["wireguard"], "public_key"));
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
                                    let (label, tone) = status.data.with(|v| {
                                        service_state_v2_meta(&text(&v["wireguard"], "service_state"))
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
                                    aria-pressed=move || (peer_status_filter.get() == "all").to_string()
                                    on:click=move |_| peer_status_filter.set("all")
                                >
                                    <span>{move || tt(context, "All")}</span>
                                    <span class="tabular-nums af-net-seg-count">
                                        {move || peer_counts.get().0}
                                    </span>
                                </button>
                                <button
                                    type="button"
                                    aria-pressed=move || (peer_status_filter.get() == "connected").to_string()
                                    on:click=move |_| peer_status_filter.set("connected")
                                >
                                    <span>{move || tt(context, "Connected")}</span>
                                    <span class="tabular-nums af-net-seg-count">
                                        {move || peer_counts.get().1}
                                    </span>
                                </button>
                                <button
                                    type="button"
                                    aria-pressed=move || (peer_status_filter.get() == "idle").to_string()
                                    on:click=move |_| peer_status_filter.set("idle")
                                >
                                    <span>{move || tt(context, "Idle")}</span>
                                    <span class="tabular-nums af-net-seg-count">
                                        {move || peer_counts.get().2}
                                    </span>
                                </button>
                                <button
                                    type="button"
                                    aria-pressed=move || (peer_status_filter.get() == "never").to_string()
                                    on:click=move |_| peer_status_filter.set("never")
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
                                            peer_rows_map.with_untracked(|map| map.get(&key).cloned())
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
                                    <th role="columnheader" scope="col" aria-sort=move || sort_aria("peer_label")>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort("peer_label")>
                                            <span>{move || tt(context, "Peer")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph("peer_label")}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" aria-sort=move || sort_aria("status_label")>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort("status_label")>
                                            <span>{move || tt(context, "Status")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph("status_label")}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-net-hide-sm af-net-wg-col-ips" aria-sort=move || sort_aria("allowed_ips")>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort("allowed_ips")>
                                            <span>{move || tt(context, "Client IPs")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph("allowed_ips")}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-net-hide-sm af-net-wg-col-endpoint" aria-sort=move || sort_aria("endpoint")>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort("endpoint")>
                                            <span>{move || tt(context, "Cluster.colEndpoint")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph("endpoint")}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-net-hide-sm" aria-sort=move || sort_aria("handshake_age")>
                                        <button type="button" class="af-net-sort-btn" on:click=move |_| toggle_sort("handshake_age")>
                                            <span>{move || tt(context, "Last handshake")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph("handshake_age")}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-v2-num af-net-hide-sm af-net-wg-col-rx" data-align="right" aria-sort=move || sort_aria("rx")>
                                        <button type="button" class="af-net-sort-btn af-net-sort-btn-num" on:click=move |_| toggle_sort("rx")>
                                            <span>{move || tt(context, "Received")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph("rx")}
                                            </span>
                                        </button>
                                    </th>
                                    <th role="columnheader" scope="col" class="af-v2-num af-net-hide-sm af-net-wg-col-tx" data-align="right" aria-sort=move || sort_aria("tx")>
                                        <button type="button" class="af-net-sort-btn af-net-sort-btn-num" on:click=move |_| toggle_sort("tx")>
                                            <span>{move || tt(context, "Sent")}</span>
                                            <span class="af-net-sort-glyph" aria-hidden="true">
                                                {move || sort_glyph("tx")}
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
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| {
                                                        let label = text(peer, "peer_label");
                                                        let unnamed = peer["unnamed"].as_bool() == Some(true);
                                                        let live_only =
                                                            peer["live_only"].as_bool() == Some(true);
                                                        let icon = wg_peer_device_icon(if unnamed {
                                                            ""
                                                        } else {
                                                            &label
                                                        });
                                                        (label, unnamed, live_only, icon)
                                                    })
                                                    .unwrap_or_else(|| {
                                                        (String::new(), true, false, IconName::Laptop)
                                                    })
                                            })
                                        });
                                        let row_icon =
                                            Memo::new(move |_| row_identity.with(|(_, _, _, icon)| *icon));
                                        let row_status = Memo::new(move |_| {
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| {
                                                        let label = text(peer, "status_label");
                                                        let tone = peer["status_tone"]
                                                            .as_str()
                                                            .unwrap_or("idle")
                                                            .to_string();
                                                        (label, tone)
                                                    })
                                                    .unwrap_or_else(|| {
                                                        (String::new(), "idle".to_string())
                                                    })
                                            })
                                        });
                                        let row_allowed_ips = Memo::new(move |_| {
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| text(peer, "allowed_ips"))
                                                    .unwrap_or_default()
                                            })
                                        });
                                        let row_endpoint = Memo::new(move |_| {
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| text(peer, "endpoint"))
                                                    .unwrap_or_default()
                                            })
                                        });
                                        let row_handshake = Memo::new(move |_| {
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| {
                                                        (
                                                            peer["handshake_secs"].is_null(),
                                                            text(peer, "handshake_age"),
                                                        )
                                                    })
                                                    .unwrap_or((true, String::new()))
                                            })
                                        });
                                        let row_rx = Memo::new(move |_| {
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| match peer["rx"].as_f64() {
                                                        Some(bytes) => fmt_bytes(context, bytes),
                                                        None => fmt_or_dash(&text(peer, "rx")),
                                                    })
                                                    .unwrap_or_else(|| fmt_or_dash(""))
                                            })
                                        });
                                        let row_tx = Memo::new(move |_| {
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| match peer["tx"].as_f64() {
                                                        Some(bytes) => fmt_bytes(context, bytes),
                                                        None => fmt_or_dash(&text(peer, "tx")),
                                                    })
                                                    .unwrap_or_else(|| fmt_or_dash(""))
                                            })
                                        });
                                        let row_copy_key = Memo::new(move |_| {
                                            row_peer.with(|peer| {
                                                peer.as_ref()
                                                    .map(|peer| text(peer, "public_key"))
                                                    .unwrap_or_default()
                                            })
                                        });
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
                                                    if let Some(peer) = row_peer.get_untracked() {
                                                        peer_focused_key
                                                            .set(Some(row_key_click.clone()));
                                                        open_edit(peer);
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
                                                            row_status.with(|(_, tone)| tone.clone())
                                                        }
                                                    >
                                                        <span
                                                            class="af-v2-dot"
                                                            data-tone=move || {
                                                                row_status.with(|(_, tone)| tone.clone())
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
                                                                if let Some(peer) =
                                                                    row_peer.get_untracked()
                                                                {
                                                                    open_edit(peer);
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
                                                                if let Some(peer) =
                                                                    row_peer.get_untracked()
                                                                {
                                                                    open_revoke(peer);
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
                        {move || selected.with(|v| text(v, "public_key"))}
                    </code>
                    <Show when=move || {
                        !selected.with(|v| text(v, "public_key").trim().is_empty())
                    }>
                        <button
                            type="button"
                            class="af-v2-icon-btn af-v2-icon-btn--sm"
                            aria-label=move || tt(context, "Cluster.copyPubkey")
                            title=move || tt(context, "Cluster.copyPubkey")
                            on:click=move |_| {
                                let key = selected.with_untracked(|v| text(v, "public_key"));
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
                selected.with(|v| match wg_revoke_peer_label(v) {
                    Some(peer) => {
                        tt_with(context, "Revoke WireGuard peer {peer}?", &[("peer", &peer)])
                    }
                    None => tt(context, "Revoke this WireGuard peer?"),
                })
            })
            message=Signal::derive(move || {
                selected.with(|v| match wg_revoke_peer_label(v) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_actions_returns_only_valid_transitions() {
        for active in ["active", "activating", "reloading", " ACTIVE "] {
            assert_eq!(daemon_actions(active), &["restart", "stop"], "{active}");
        }
        for stopped in ["inactive", "failed", "dead", "deactivating", "Failed"] {
            assert_eq!(daemon_actions(stopped), &["start"], "{stopped}");
        }
        for unknown in ["", "unknown", "other", "   "] {
            assert_eq!(
                daemon_actions(unknown),
                &["restart", "stop", "start"],
                "{unknown}"
            );
        }
    }

    #[test]
    fn wg_peers_sort_connected_then_idle_then_never_then_by_name() {
        let now_ms = 1_700_000_500_000.0;
        let mut peers = [
            json!({"name": "", "public_key": "k4", "latest_handshake": 0}),
            json!({"name": "zulu", "public_key": "k3", "latest_handshake": 1_700_000_400}),
            json!({"name": "alpha", "public_key": "k2", "latest_handshake": 1_700_000_100}),
            json!({"name": "bravo", "public_key": "k1", "latest_handshake": 1_700_000_490}),
            json!({"name": "charlie", "public_key": "k5", "latest_handshake": 0}),
        ];
        peers.sort_by_key(|p| wg_peer_sort_key(p, now_ms));
        let keys: Vec<_> = peers.iter().map(|p| text(p, "public_key")).collect();
        // Connected: bravo (k1), zulu (k3) -> Idle: alpha (k2) -> Never: charlie (k5), unnamed (k4)
        assert_eq!(keys, vec!["k1", "k3", "k2", "k5", "k4"]);
    }

    #[test]
    fn wg_status_tone_tones_connected_only() {
        assert_eq!(wg_status_tone(LinkState::Connected), "ok");
        assert_eq!(wg_status_tone(LinkState::Idle), "idle");
        assert_eq!(wg_status_tone(LinkState::Never), "idle");
        assert_eq!(wireguard_state_v2_meta("running"), ("Running", Some("ok")));
        assert_eq!(wireguard_state_v2_meta("error"), ("Error", Some("bad")));
        assert_eq!(wireguard_state_v2_meta("stopped"), ("Stopped", None));
    }

    #[test]
    fn wg_peer_filter_folds_unicode_case_including_umlauts() {
        let peer = json!({
            "peer_label": "Über-München",
            "status_label": "Connected",
            "allowed_ips": "10.66.66.2/32",
            "endpoint": "198.51.100.14:51820",
            "handshake_age": "15s ago",
            "public_key": "pk-munich",
            "live_only": false
        });
        assert!(wg_peer_matches_query(&peer, "", "Live only"));
        assert!(wg_peer_matches_query(&peer, "über", "Live only"));
        assert!(wg_peer_matches_query(&peer, "ÜBER", "Live only"));
        assert!(wg_peer_matches_query(&peer, "MÜNCHEN", "Live only"));
        assert!(wg_peer_matches_query(&peer, "münchen", "Live only"));
        assert!(!wg_peer_matches_query(&peer, "berlin", "Live only"));

        let live_peer = json!({
            "peer_label": "ephemeral",
            "live_only": true
        });
        assert!(wg_peer_matches_query(&live_peer, "nur live", "Nur Live"));
    }

    #[test]
    fn wg_peer_row_keys_prefer_public_key_and_fallback_uniquely() {
        let rows = [
            json!({"public_key": "pk-a"}),
            json!({"public_key": ""}),
            json!({"public_key": "  "}),
            json!({"public_key": "pk-a"}),
            json!({}),
        ];
        assert_eq!(
            wg_peer_row_keys(&rows),
            vec!["pk:pk-a", "anon:|", "anon:|#2", "pk:pk-a#2", "anon:|#3"]
        );
    }

    #[test]
    fn wg_peer_row_keys_do_not_depend_on_position() {
        let laptop = json!({"name": "laptop", "allowed_ips": "10.66.66.2/32"});
        let phone = json!({"name": "phone", "allowed_ips": "10.66.66.3/32"});
        let other = json!({"public_key": "pk-z"});
        let before = wg_peer_row_keys(&[laptop.clone(), phone.clone()]);
        let after = wg_peer_row_keys(&[other, phone, laptop]);
        assert_eq!(before[0], after[2]);
        assert_eq!(before[1], after[1]);
        assert_eq!(before[0], "anon:laptop|10.66.66.2/32");
    }

    #[test]
    fn wg_revoke_peer_label_and_sort_glyph_cover_named_unnamed_and_sort_states() {
        assert_eq!(
            wg_revoke_peer_label(&json!({"name": "alex-workstation", "public_key": "pk-1"})),
            Some("alex-workstation".to_string())
        );
        assert_eq!(
            wg_revoke_peer_label(&json!({"name": "  ", "public_key": "pk-1"})),
            Some("pk-1".to_string())
        );
        assert_eq!(wg_revoke_peer_label(&Value::Null), None);

        assert_eq!(wg_sort_glyph("", false, "peer_label"), "↕");
        assert_eq!(wg_sort_glyph("rx", false, "peer_label"), "↕");
        assert_eq!(wg_sort_glyph("peer_label", false, "peer_label"), "↑");
        assert_eq!(wg_sort_glyph("peer_label", true, "peer_label"), "↓");
    }
}
