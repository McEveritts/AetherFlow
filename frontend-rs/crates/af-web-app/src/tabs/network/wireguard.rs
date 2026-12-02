use super::*;

pub(super) fn daemon_actions(service_state: &str) -> &'static [&'static str] {
    match service_state.trim().to_ascii_lowercase().as_str() {
        "active" | "activating" | "reloading" => &["restart", "stop"],
        "inactive" | "failed" | "dead" | "deactivating" => &["start"],
        _ => &["start", "stop", "restart"],
    }
}

pub(super) fn wireguard_state_meta(state: &str) -> (&'static str, &'static str) {
    match state.trim() {
        "running" => ("Running", "af-status af-status-ok"),
        "stopped" => ("Stopped", "af-tag"),
        "error" => ("Error", "af-status af-status-bad"),
        "not_installed" => ("Not installed", "af-tag"),
        _ => ("Unknown", "af-tag"),
    }
}

pub(super) fn wg_status_tone_class(state: LinkState) -> &'static str {
    match state {
        LinkState::Connected => "af-status af-status-ok",
        LinkState::Idle | LinkState::Never => "af-tag",
    }
}

pub(super) fn wg_peer_sort_key(peer: &Value, now_ms: f64) -> (u8, bool, String, String) {
    let rank = match wg_link_state(peer, now_ms) {
        LinkState::Connected => 0,
        LinkState::Idle => 1,
        LinkState::Never => 2,
    };
    let name = text(peer, "name").trim().to_ascii_lowercase();
    let unnamed = name.is_empty();
    (rank, unnamed, name, text(peer, "public_key"))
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
        let service_state = status.data.with(|v| text(&v[provider], "service_state"));
        daemon_actions(&service_state)
    });
    view! {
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
                                {move || tt(
                                    context,
                                    match command {
                                        "start" => "Start daemon",
                                        "stop" => "Stop daemon",
                                        _ => "Restart daemon",
                                    },
                                )}
                            </button>
                        }
                    })
                    .collect_view()
            }}
        </div>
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
    let peer_rows = Signal::derive(move || {
        let now = now_ms();
        let mut peers = status.data.get()["wireguard"]["peers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        peers.sort_by_key(|peer| wg_peer_sort_key(peer, now));
        peers
            .into_iter()
            .map(|mut peer| {
                let raw_name = text(&peer, "name");
                peer["peer_label"] = json!(if raw_name.trim().is_empty() {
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
                let live_only = peer.get("persistent").and_then(Value::as_bool) == Some(false);
                peer["status_label"] = json!(if live_only {
                    tt_with(context, "{status} · live only", &[("status", &base_status)])
                } else {
                    base_status
                });
                peer["status_tone"] = json!(wg_status_tone_class(link_state));
                peer["handshake_age"] = json!(match age_secs(&peer["latest_handshake"], now) {
                    Some(secs) => relative_age(context, secs),
                    None => tt(context, "Never"),
                });
                // Counters arrive as numbers or digit strings; the grid needs a
                // number to format and sort a byte count.
                for (field, display) in [("transfer_rx", "rx"), ("transfer_tx", "tx")] {
                    let raw = text(&peer, field);
                    peer[display] = match raw.trim().parse::<f64>() {
                        Ok(count) if count.is_finite() && count >= 0.0 => json!(count),
                        _ if raw.trim().is_empty() => Value::Null,
                        _ => json!(raw),
                    };
                }
                peer
            })
            .collect::<Vec<_>>()
    });
    let runner_down = Memo::new(move |_| status.data.with(is_runner_unavailable));
    view! {
        <div class="min-w-0 max-w-full">
        <section class="af-section min-w-0 max-w-full">
            <div class="af-section-head">
                <div class="af-net-section-title">
                    <h2>{move || tt(context, "WireGuard")}</h2>
                    {move || {
                        if runner_down.get() {
                            view! { <span class="af-tag">{tt(context, "Unavailable")}</span> }
                        } else {
                            let state = status.data.with(|v| text(&v["wireguard"], "state"));
                            let (label, class) = wireguard_state_meta(&state);
                            view! { <span class=class>{tt(context, label)}</span> }
                        }
                    }}
                </div>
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
                    {move || tt(context, "Create Peer")}
                </button>
            </div>
            <Show when=move || {
                status.data.with(|v| {
                    let err = text(&v["wireguard"], "error");
                    let runner_down = is_runner_unavailable(v);
                    let runner_err = runner_unavailable_message(v);
                    !err.trim().is_empty() && (!runner_down || err.trim() != runner_err.trim())
                })
            }>
                <p role="alert" class="af-notice af-notice-danger text-sm mb-4">
                    {move || status.data.with(|v| text(&v["wireguard"], "error"))}
                </p>
            </Show>
            <dl class="af-net-facts mb-6">
                <div class="af-net-fact">
                    <dt class="af-caps">{move || tt(context, "Interface")}</dt>
                    <dd class="af-net-fact-val">
                        {move || {
                            if runner_down.get() {
                                return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                            }
                            let iface = status.data.with(|v| text(&v["wireguard"], "interface"));
                            if iface.trim().is_empty() {
                                view! { <span>{fmt_or_dash("")}</span> }.into_any()
                            } else {
                                view! { <span class="font-mono">{iface}</span> }.into_any()
                            }
                        }}
                    </dd>
                </div>
                <div class="af-net-fact">
                    <dt class="af-caps">{move || tt(context, "Listen port")}</dt>
                    <dd class="af-net-fact-val tabular-nums">
                        {move || {
                            if runner_down.get() {
                                fmt_or_dash("")
                            } else {
                                status.data.with(|v| tt(context, &wireguard_listen(&v["wireguard"])))
                            }
                        }}
                    </dd>
                </div>
                <div class="af-net-fact">
                    <dt class="af-caps">{move || tt(context, "Addresses")}</dt>
                    <dd class="af-net-fact-val">
                        {move || {
                            if runner_down.get() {
                                return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                            }
                            let addrs = status.data.with(|v| wireguard_address_items(&v["wireguard"]));
                            if addrs.is_empty() {
                                return view! { <span>{tt(context, "None assigned")}</span> }.into_any();
                            }
                            let last = addrs.len().saturating_sub(1);
                            addrs
                                .into_iter()
                                .enumerate()
                                .map(move |(idx, addr)| {
                                    let is_last = idx == last;
                                    let token = if is_last { addr } else { format!("{addr},") };
                                    view! {
                                        <span class="font-mono inline-block max-w-full break-words">{token}</span>
                                        {(!is_last).then_some(" ")}
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                    </dd>
                </div>
                <div class="af-net-fact">
                    <dt class="af-caps">{move || tt(context, "Next client address")}</dt>
                    <dd class="af-net-fact-val">
                        {move || {
                            if runner_down.get() {
                                return view! { <span>{fmt_or_dash("")}</span> }.into_any();
                            }
                            let next_ip = status.data.with(|v| text(&v["wireguard"], "next_ip"));
                            if next_ip.trim().is_empty() {
                                view! { <span>{fmt_or_dash("")}</span> }.into_any()
                            } else {
                                view! { <span class="font-mono">{next_ip}</span> }.into_any()
                            }
                        }}
                    </dd>
                </div>
                <div class="af-net-fact af-net-fact-wide">
                    <dt class="af-caps">{move || tt(context, "Public key")}</dt>
                    <dd class="af-net-fact-inline">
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
                                view! {
                                    <span class="font-mono text-xs break-all min-w-0">{key}</span>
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
                                class="af-btn af-flush-start af-net-copy-btn"
                                on:click=move |_| {
                                    let key = status
                                        .data
                                        .with_untracked(|v| text(&v["wireguard"], "public_key"));
                                    copy_to_clipboard(context, key);
                                }
                            >
                                {move || tt(context, "Copy")}
                            </button>
                        </Show>
                    </dd>
                </div>
                <div class="af-net-fact af-net-fact-wide">
                    <dt class="af-caps">{move || tt(context, "Daemon")}</dt>
                    <dd class="af-net-daemon-dd mt-1">
                        {move || {
                            if runner_down.get() {
                                view! {
                                    <span class="text-sm text-[var(--af-fg-primary)]">
                                        {fmt_or_dash("")}
                                    </span>
                                }
                                .into_any()
                            } else {
                                let (label, cls) = status.data.with(|v| {
                                    service_state_meta(&text(&v["wireguard"], "service_state"))
                                });
                                view! { <span class=cls>{tt(context, label)}</span> }.into_any()
                            }
                        }}
                        <ProviderControl provider="wireguard" status />
                    </dd>
                </div>
            </dl>
            <Show
                when=move || !runner_down.get() || !peer_rows.with(Vec::is_empty)
                fallback=move || {
                    view! {
                        <EmptyState title="Unavailable while the runner is down" />
                    }
                }
            >
                <ToneDataGrid
                    label="WireGuard peers"
                    rows=peer_rows
                    status_key="status_label"
                    tone_key="status_tone"
                    columns=vec![
                        GridColumn::new("peer_label", "Peer").medium(),
                        GridColumn::new("status_label", "Status").medium(),
                        GridColumn::new("allowed_ips", "Client IPs").medium(),
                        GridColumn::new("endpoint", "Remote endpoint").medium(),
                        GridColumn::new("handshake_age", "Last handshake").medium(),
                        GridColumn::bytes("rx", "RX").narrow(),
                        GridColumn::bytes("tx", "TX").narrow(),
                        GridColumn::new("public_key", "Public key").narrow(),
                    ]
                    on_select=Callback::new(move |peer: Value| {
                        if busy.get_untracked() {
                            return;
                        }
                        let mut value = peer_form(&status.data.get_untracked());
                        for field in ["name", "public_key", "allowed_ips", "endpoint"] {
                            value[field] = json!(text(&peer,field));
                        }
                        value["keepalive"] = json!(
                            peer["persistent_keepalive"].as_u64().unwrap_or(25).to_string()
                        );
                        form.update(|d| d.mark_saved(value));
                        selected.set(peer);
                        editing.set(true);
                    })
                />
            </Show>
        </section>
        <Modal open=create title="Create WireGuard peer">
            <div class="grid sm:grid-cols-2 gap-4">
                <DraftInput draft=form field="name" label="Peer name" />
                <label class="block min-w-0">
                    <span class="block text-xs text-slate-400 mb-1.5">
                        {move || tt(context, "Client public key")}
                    </span>
                    <input
                        class="af-input w-full min-w-0"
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
            <p class="af-notice af-notice-warn my-4">
                {move || tt(
                    context,
                    "Generated private keys stay in this browser view. Download the configuration or scan the QR code after enrollment; it cannot be retrieved later.",
                )}
            </p>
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
                <p class="af-caps">{move || tt(context, "Public key")}</p>
                <p class="font-mono text-xs break-all mt-1">
                    {move || selected.with(|v| text(v, "public_key"))}
                </p>
            </div>
            <div class="grid sm:grid-cols-2 gap-4">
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
                    <span
                        role="status"
                        class="text-xs text-slate-400 basis-full text-end me-3 sm:basis-auto sm:me-2"
                    >
                        {move || {
                            if form.with(FormDraft::is_dirty) {
                                tt(context, "Common.unsavedChanges")
                            } else {
                                tt(context, "Common.upToDate")
                            }
                        }}
                    </span>
                    <button type="button" class="af-btn" on:click=move |_| editing.set(false)>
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
            <p class="af-notice af-notice-warn mb-4">
                {move || tt(
                    context,
                    "Save this configuration securely. Closing the dialog clears its private key from this view.",
                )}
            </p>
            <div class="bg-white inline-block p-3 rounded-sm">
                <QrCodeSvg
                    payload=Signal::derive(move || exported.get())
                    label="WireGuard client configuration QR code"
                />
            </div>
            <pre class="af-code p-3 text-xs whitespace-pre-wrap break-all max-h-72 overflow-auto my-4">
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
            title="Revoke this WireGuard peer?"
            message="The selected peer will immediately lose VPN access and its persistent configuration will be removed."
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
                &["start", "stop", "restart"],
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
    fn wg_status_tone_class_tones_connected_only() {
        assert_eq!(
            wg_status_tone_class(LinkState::Connected),
            "af-status af-status-ok"
        );
        assert_eq!(wg_status_tone_class(LinkState::Idle), "af-tag");
        assert_eq!(wg_status_tone_class(LinkState::Never), "af-tag");
    }
}
