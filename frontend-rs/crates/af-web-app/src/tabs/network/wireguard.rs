use super::*;

#[component]
pub(super) fn ProviderControl(provider: &'static str, status: ApiResource) -> impl IntoView {
    let context = app();
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let confirm = RwSignal::new(false);
    let action = RwSignal::new("start".to_string());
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
    view! {
        <div class="af-actions my-3">
            {["start", "stop", "restart"]
                .into_iter()
                .map(move |command| {
                    view! {
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || {
                                busy.get()
                                    || !context.can_write_area(crate::state::PeerArea::Network)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Network, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if !context.is_admin_untracked()
                                    || !context
                                        .can_write_area_untracked(crate::state::PeerArea::Network)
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
                .collect_view()}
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
        status.data.get()["wireguard"]["peers"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|mut peer| {
                peer["handshake_age"] = json!(handshake_age(context, &peer));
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
    view! {
        <section class="af-section min-w-0 max-w-full">
            <div class="af-section-head">
                <h2>{move || tt(context, "WireGuard (wg0) VPN")}</h2>
                <div class="af-actions">
                    <button
                        type="button"
                        class="af-btn-primary"
                        disabled=move || {
                            busy.get()
                                || status.data.get()["wireguard"]["state"] != "running"
                                || !context.can_write_area(crate::state::PeerArea::Network)
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Network, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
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
            </div>
            <div class="grid sm:grid-cols-2 gap-x-10 gap-y-2 text-sm">
                <p>
                    {move || {
                        status
                            .data
                            .with(|v| {
                                tt_with(
                                    context,
                                    "Interface: {iface} · State: {state} · Service: {service}",
                                    &[
                                        ("iface", &fmt_or_dash(&text(&v["wireguard"], "interface"))),
                                        ("state", &state_word(context, &v["wireguard"], "state")),
                                        (
                                            "service",
                                            &state_word(context, &v["wireguard"], "service_state"),
                                        ),
                                    ],
                                )
                            })
                    }}
                </p>
                <p>
                    {move || {
                        status
                            .data
                            .with(|v| {
                                tt_with(context, "Listen port: {port} · Addresses: {addresses}", &[("port", &tt(context, &wireguard_listen(&v["wireguard"]))), ("addresses", &tt(context, &wireguard_addresses(&v["wireguard"])))])
                            })
                    }}
                </p>
                <p class="break-all sm:col-span-2">
                    {move || {
                        status
                            .data
                            .with(|v| {
                                tt_with(context, "Public key: {key}", &[("key", &tt(context, &wireguard_public_key(&v["wireguard"])))])
                            })
                    }}
                </p>
                <p role="alert" class="text-rose-300 sm:col-span-2 empty:hidden">
                    {move || status.data.with(|v| text(&v["wireguard"], "error"))}
                </p>
            </div>
            <ProviderControl provider="wireguard" status />
            <DataGrid
                label="WireGuard peers"
                rows=peer_rows
                columns=vec![
                    GridColumn::new("name", "Peer").medium(),
                    GridColumn::new("public_key", "Public key"),
                    GridColumn::new("allowed_ips", "Client IPs").wide(),
                    GridColumn::new("endpoint", "Remote endpoint").medium(),
                    GridColumn::new("handshake_age", "Handshake age").medium(),
                    GridColumn::bytes("rx", "RX"),
                    GridColumn::bytes("tx", "TX"),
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
            <p class="font-mono text-xs break-all mb-4">
                {move || selected.with(|v| text(v, "public_key"))}
            </p>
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
            busy
            danger=true
            on_confirm=remove
        />
    }
}
