use super::*;

#[component]
pub(super) fn EventsAdmin() -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let status = RwSignal::new(String::new());
    let trigger = RwSignal::new(String::new());
    let user = RwSignal::new(String::new());
    let limit = RwSignal::new("100".to_owned());
    let audit = use_api_when(
        can_read_files,
        Signal::derive(move || {
            let mut url = format!("{BASE}/events?limit={}", encode(&limit.get()));
            if !status.get().is_empty() {
                url.push_str(&format!("&status={}", encode(&status.get())));
            }
            if !trigger.get().is_empty() {
                url.push_str(&format!("&trigger={}", encode(&trigger.get())));
            }
            if !user.get().is_empty() {
                url.push_str(&format!("&user_id={}", encode(&user.get())));
            }
            url
        }),
    );
    let queue = use_api_when(can_read_files, format!("{BASE}/events/queue?limit=100"));
    let settings = use_api_when(can_read_files, format!("{BASE}/events/settings"));
    let settings_draft = RwSignal::new(None::<FormDraft<Value>>);
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let failure = RwSignal::new(String::new());
    let selected = RwSignal::new(Value::Null);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Files);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        settings_draft.set(None);
        selected.set(Value::Null);
        failure.set(String::new());
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Files) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
        }
    });
    Effect::new(move |_| {
        let server = settings.data.get();
        if !server["enabled"].is_boolean() {
            return;
        }
        settings_draft.update(|draft| {
            if let Some(draft) = draft {
                draft.apply_server_refresh(server);
            } else {
                *draft = Some(FormDraft::new(server));
            }
        });
    });
    let save = move |_| {
        if busy.get_untracked() || !context.can_write_area_untracked(crate::state::PeerArea::Files)
        {
            return;
        }
        let sent = draft_value(settings_draft);
        if !sent["enabled"].is_boolean() {
            return;
        }
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .put(&format!("{BASE}/events/settings"), Some(&sent))
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                || !context.can_write_area_untracked(PeerArea::Files)
            {
                return;
            }
            busy_guard.release();
            match result {
                Ok(server) => {
                    settings_draft.update(|draft| {
                        if let Some(draft) = draft {
                            let _ = draft.acknowledge_saved(&sent, server);
                        }
                    });
                    queue.refresh();
                    context.toast(tt(context, "Event settings saved"), false);
                }
                Err(error) => failure.set(error.to_string()),
            }
        });
    };
    let acknowledge = move |_| {
        if busy.get_untracked() || !context.can_write_area_untracked(crate::state::PeerArea::Files)
        {
            return;
        }
        let id = text(&selected.get_untracked(), "event_id");
        if id.is_empty() {
            return;
        }
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!("{BASE}/events/queue/{}/ack", encode(&id)),
                    Some(&json!({})),
                )
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                || !context.can_write_area_untracked(PeerArea::Files)
            {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    selected.set(Value::Null);
                    queue.refresh();
                    context.toast(tt(context, "Event acknowledged"), false);
                }
                Err(error) => failure.set(error.to_string()),
            }
        });
    };
    let queue_rows = Signal::derive(move || {
        queue.data.get()["tasks"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|task| {
                let mut row = task["event"].clone();
                if !row.is_object() {
                    row = json!({});
                }
                for key in ["event_id", "status", "enqueued_at", "acknowledged_at"] {
                    row[key] = task[key].clone();
                }
                row
            })
            .collect::<Vec<_>>()
    });
    view! {
        <div class="space-y-5">
            <Section title=Signal::derive(move || tt(context, "McBrowser.auditEventsTitle"))>
                <Show when=move || !can_read_files.get()>
                    <p role="status" class="af-notice af-notice-warn text-xs mb-3">
                        {move || {
                            context
                                .area_block_reason(PeerArea::Files, false)
                                .unwrap_or_default()
                        }}
                    </p>
                </Show>
                <div class="flex flex-wrap gap-3 mb-4">
                    <label class="text-xs">
                        {move || tt(context, "Status")}
                        <select
                            class=FORM
                            prop:value=move || status.get()
                            on:change=move |event| status.set(event_target_value(&event))
                        >
                            <option value="">{move || tt(context, "All")}</option>
                            <option value="pending">{move || tt(context, "Pending")}</option>
                            <option value="completed">{move || tt(context, "Completed")}</option>
                            <option value="failed">{move || tt(context, "Failed")}</option>
                        </select>
                    </label>
                    <label class="text-xs">
                        {move || tt(context, "Trigger")}
                        <select
                            class=FORM
                            prop:value=move || trigger.get()
                            on:change=move |event| trigger.set(event_target_value(&event))
                        >
                            <option value="">{move || tt(context, "All mutations")}</option>
                            {[
                                "upload_completed",
                                "entry_deleted",
                                "file_saved",
                                "entry_copied",
                                "entry_renamed",
                                "share_created",
                                "share_revoked",
                            ]
                                .into_iter()
                                .map(|key| {
                                    view! {
                                        <option value=key>
                                            {move || tt(context, &key.replace('_', " "))}
                                        </option>
                                    }
                                })
                                .collect_view()}
                        </select>
                    </label>
                    <label class="text-xs">
                        {move || tt(context, "User ID")}
                        <input
                            class=FORM
                            type="number"
                            min="1"
                            prop:value=move || user.get()
                            on:change=move |event| user.set(event_target_value(&event))
                        />
                    </label>
                    <label class="text-xs">
                        {move || tt(context, "Limit")}
                        <select
                            class=FORM
                            prop:value=move || limit.get()
                            on:change=move |event| limit.set(event_target_value(&event))
                        >
                            <option value="100">{move || tt(context, "100")}</option>
                            <option value="250">{move || tt(context, "250")}</option>
                            <option value="500">{move || tt(context, "500")}</option>
                        </select>
                    </label>
                    <button
                        type="button"
                        class="af-btn af-flush-start af-flush-end self-end"
                        disabled=move || !can_read_files.get()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Files, false)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if can_read_files.get_untracked() {
                                audit.refresh();
                                queue.refresh();
                                settings.refresh();
                            }
                        }
                        aria-label=move || tt(context, "Refresh")
                    >
                        {move || tt(context, "Common.refresh")}
                    </button>
                </div>
                <Show when=move || audit.loading.get()>
                    <SkeletonBox class="h-24" />
                </Show>
                <p role="alert" class="text-sm text-rose-300">
                    {move || audit.error.get().map(|error| tt(context, &error.to_string()))}
                </p>
                <Show when=move || audit.data.get()["truncated"] == true>
                    <p class="af-notice af-notice-warn text-xs">
                        {move || tt(
                            context,
                            "More events exist. Narrow the filters or increase the limit.",
                        )}
                    </p>
                </Show>
                <DataGrid
                    label="McBrowser audit events"
                    columns=vec![
                        GridColumn::new("timestamp", "Time").medium(),
                        GridColumn::new("username", "User"),
                        GridColumn::new("trigger", "Trigger"),
                        GridColumn::new("relative_path", "Path").wide(),
                        GridColumn::new("destination_path", "Destination").wide(),
                        GridColumn::bytes("byte_delta", "Byte delta"),
                        GridColumn::label("status", "Status"),
                        GridColumn::label("error_code", "Error"),
                    ]
                    rows=Signal::derive(move || {
                        audit.data.get()["events"].as_array().cloned().unwrap_or_default()
                    })
                />
            </Section>
            <Section title="Event delivery queue">
                <div class="flex flex-wrap gap-x-5 gap-y-2 items-center mb-4">
                    <label class="flex gap-2 text-sm">
                        <input
                            type="checkbox"
                            disabled=move || {
                                busy.get() || settings.loading.get()
                                    || settings_draft.with(Option::is_none)
                                    || !context.can_write_area(crate::state::PeerArea::Files)
                            }
                            prop:checked=move || draft_value(settings_draft)["enabled"] == true
                            on:change=move |event| {
                                let enabled = event_target_checked(&event);
                                draft_edit(settings_draft, "enabled", json!(enabled));
                                draft_edit(settings_draft, "queue_enabled", json!(enabled));
                            }
                        />
                        {move || tt(context, "Enable event queue")}
                    </label>
                    <div class="af-actions">
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || {
                                busy.get()
                                    || !context.can_write_area(crate::state::PeerArea::Files)
                                    || !settings_draft
                                        .with(|draft| draft.as_ref().is_some_and(FormDraft::is_dirty))
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Files, true)
                                    .unwrap_or_default()
                            }
                            on:click=save
                        >
                            {move || tt(context, "Save event settings")}
                        </button>
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || {
                                busy.get()
                                    || selected.get()["status"] != "queued"
                                    || !context.can_write_area(crate::state::PeerArea::Files)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Files, true)
                                    .unwrap_or_default()
                            }
                            on:click=acknowledge
                        >
                            {move || tt(context, "Acknowledge selected task")}
                        </button>
                    </div>
                </div>
                <p role="alert" class="text-sm text-rose-300">
                    {move || tt(context, &failure.get())}
                </p>
                <p role="alert" class="text-sm text-rose-300">
                    {move || {
                        settings
                            .error
                            .get()
                            .or_else(|| queue.error.get())
                            .map(|error| tt(context, &error.to_string()))
                    }}
                </p>
                <DataGrid
                    label="Queued McBrowser event tasks"
                    columns=vec![
                        GridColumn::new("event_id", "Event"),
                        GridColumn::new("trigger", "Trigger"),
                        GridColumn::new("relative_path", "Path").wide(),
                        GridColumn::label("status", "Status"),
                        GridColumn::new("enqueued_at", "Queued at"),
                    ]
                    rows=queue_rows
                    on_select=Callback::new(move |row| selected.set(row))
                />
            </Section>
        </div>
    }
}
