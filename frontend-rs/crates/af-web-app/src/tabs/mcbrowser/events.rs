use super::*;
use af_web_ui::{Icon, IconName};

fn trigger_translation_key(raw: &str) -> String {
    raw.trim().replace('_', " ")
}

fn with_trigger_label_value(mut row: Value, label: String) -> Value {
    if !label.is_empty() {
        if let Some(object) = row.as_object_mut() {
            object.insert("trigger_label".to_owned(), json!(label));
        }
    }
    row
}

/// The McBrowser audit trigger ids the catalogs translate, in Trigger-filter order. The
/// one list for every audit view: the McBrowser Trigger filter and audit tables, and the
/// File Share audit log (through [`audit_trigger_key`]).
pub(crate) const AUDIT_TRIGGER_IDS: [&str; 7] = [
    "upload_completed",
    "entry_deleted",
    "file_saved",
    "entry_copied",
    "entry_renamed",
    "share_created",
    "share_revoked",
];

/// The catalog key for a known audit trigger ("file_saved" -> "file saved"), or `None`
/// for an id the catalogs do not know.
pub(crate) fn audit_trigger_key(trigger: &str) -> Option<String> {
    let trigger = trigger.trim();
    AUDIT_TRIGGER_IDS
        .contains(&trigger)
        .then(|| trigger_translation_key(trigger))
}

fn with_trigger_label(row: Value, context: AppContext) -> Value {
    let raw = text(&row, "trigger");
    // Unknown ids are humanized too, so the table never shows snake_case.
    let key = trigger_translation_key(&raw);
    let label = if key.is_empty() {
        String::new()
    } else {
        tt(context, &key)
    };
    with_trigger_label_value(row, label)
}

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
    let audit_rows = Memo::new(move |_| {
        audit.data.get()["events"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|row| with_trigger_label(row, context))
            .collect::<Vec<_>>()
    });
    let queue_rows = Memo::new(move |_| {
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
                with_trigger_label(row, context)
            })
            .collect::<Vec<_>>()
    });
    view! {
        <div class="af-fx-sec af-fx-events-sec">
            // DataGrid shows its "Filter rows" search only when it has rows; the panel
            // reserves the bar's filter column on this flag, not on DataGrid's own markup.
            <section
                class="af-v2-panel af-fx-panel af-fx-events-panel"
                data-filter-column=move || (!audit_rows.with(Vec::is_empty)).then_some("true")
            >
                <div class="af-fx-head">
                    <h2>{move || tt(context, "McBrowser.auditEventsTitle")}</h2>
                    <Show when=move || audit.data.get()["truncated"] == true>
                        <span class="af-fx-trunc" role="status">
                            <Icon name=IconName::CircleAlert />
                            <span>
                                {move || tt(
                                    context,
                                    "More events exist. Narrow the filters or increase the limit.",
                                )}
                            </span>
                        </span>
                    </Show>
                </div>
                <Show when=move || !can_read_files.get()>
                    <div class="af-fx-panel-alert">
                        <div role="status" class="af-fx-callout" data-tone="warn">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || {
                                    context
                                        .area_block_reason(PeerArea::Files, false)
                                        .unwrap_or_default()
                                }}
                            </span>
                        </div>
                    </div>
                </Show>
                <div class="af-fx-filters af-fx-events-filters">
                    <label class="af-fx-filter-ctl af-fx-filter-select">
                        <span class="af-fx-filter-lbl">{move || tt(context, "Status")}</span>
                        <span class="af-fx-select-wrap">
                            <span class="af-fx-select-sizer" aria-hidden="true">
                                {move || match status.get().as_str() {
                                    "pending" => tt(context, "Pending"),
                                    "completed" => tt(context, "Completed"),
                                    "failed" => tt(context, "Failed"),
                                    _ => tt(context, "All"),
                                }}
                            </span>
                            <select
                                class="af-fx-select-native"
                                prop:value=move || status.get()
                                on:change=move |event| status.set(event_target_value(&event))
                            >
                                <option value="">{move || tt(context, "All")}</option>
                                <option value="pending">{move || tt(context, "Pending")}</option>
                                <option value="completed">{move || tt(context, "Completed")}</option>
                                <option value="failed">{move || tt(context, "Failed")}</option>
                            </select>
                        </span>
                        <Icon name=IconName::ChevronDown class="af-fx-select-chev" />
                    </label>
                    <label class="af-fx-filter-ctl af-fx-filter-select af-fx-filter-trigger">
                        <span class="af-fx-filter-lbl">{move || tt(context, "Trigger")}</span>
                        <span class="af-fx-select-wrap">
                            <span class="af-fx-select-sizer" aria-hidden="true">
                                {move || {
                                    let current = trigger.get();
                                    if current.is_empty() {
                                        tt(context, "All mutations")
                                    } else {
                                        tt(context, &trigger_translation_key(&current))
                                    }
                                }}
                            </span>
                            <select
                                class="af-fx-select-native"
                                prop:value=move || trigger.get()
                                on:change=move |event| trigger.set(event_target_value(&event))
                            >
                                <option value="">{move || tt(context, "All mutations")}</option>
                                {AUDIT_TRIGGER_IDS
                                    .into_iter()
                                    .map(|id| {
                                        view! {
                                            <option value=id>
                                                {move || tt(context, &trigger_translation_key(id))}
                                            </option>
                                        }
                                    })
                                    .collect_view()}
                            </select>
                        </span>
                        <Icon name=IconName::ChevronDown class="af-fx-select-chev" />
                    </label>
                    <label class="af-fx-filter-ctl af-fx-filter-input">
                        <span class="af-fx-filter-lbl">{move || tt(context, "User ID")}</span>
                        <input
                            class="af-fx-num"
                            type="number"
                            min="1"
                            placeholder=move || tt(context, "Any")
                            prop:value=move || user.get()
                            on:change=move |event| user.set(event_target_value(&event))
                        />
                    </label>
                    <label class="af-fx-filter-ctl af-fx-filter-select">
                        <span class="af-fx-filter-lbl">{move || tt(context, "Limit")}</span>
                        <span class="af-fx-select-wrap">
                            <span class="af-fx-select-sizer" aria-hidden="true">
                                {move || {
                                    let current = limit.get();
                                    if current.is_empty() {
                                        tt(context, "100")
                                    } else {
                                        tt(context, &current)
                                    }
                                }}
                            </span>
                            <select
                                class="af-fx-select-native"
                                prop:value=move || limit.get()
                                on:change=move |event| limit.set(event_target_value(&event))
                            >
                                <option value="100">{move || tt(context, "100")}</option>
                                <option value="250">{move || tt(context, "250")}</option>
                                <option value="500">{move || tt(context, "500")}</option>
                            </select>
                        </span>
                        <Icon name=IconName::ChevronDown class="af-fx-select-chev" />
                    </label>
                    <button
                        type="button"
                        class="af-v2-icon-btn"
                        disabled=move || !can_read_files.get()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Files, false)
                                .unwrap_or_else(|| tt(context, "Common.refresh"))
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
                        <Icon name=IconName::RefreshCw />
                    </button>
                </div>
                <Show when=move || audit.loading.get()>
                    <div class="af-fx-events-loading">
                        <SkeletonBox class="h-24" />
                    </div>
                </Show>
                {move || {
                    audit.error.get().map(|error| {
                        view! {
                            <div class="af-fx-panel-alert">
                                <div role="alert" class="af-fx-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span class="af-fx-callout-body">
                                        {tt(context, &error.to_string())}
                                    </span>
                                </div>
                            </div>
                        }
                    })
                }}
                <div class="af-fx-grid-wrap af-fx-events-grid">
                    <DataGrid
                        label="McBrowser audit events"
                        columns=vec![
                            GridColumn::new("timestamp", "Time").medium(),
                            GridColumn::new("username", "User"),
                            GridColumn::new("trigger_label", "Trigger"),
                            GridColumn::new("relative_path", "Path").wide(),
                            GridColumn::new("destination_path", "Destination").wide(),
                            GridColumn::bytes("byte_delta", "Byte delta"),
                            GridColumn::label("status", "Status"),
                            GridColumn::label("error_code", "Error"),
                        ]
                        rows=audit_rows
                        split_footer_hint=true
                    />
                </div>
            </section>
            <section
                class="af-v2-panel af-fx-panel af-fx-queue-panel"
                data-filter-column=move || (!queue_rows.with(Vec::is_empty)).then_some("true")
            >
                <div class="af-fx-q-head">
                    <h2>{move || tt(context, "Event delivery queue")}</h2>
                    <label class="af-fx-switch-ck">
                        <input
                            type="checkbox"
                            class="af-fx-switch"
                            disabled=move || {
                                busy.get()
                                    || settings.loading.get()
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
                        <span>{move || tt(context, "Enable event queue")}</span>
                    </label>
                    <div class="af-fx-q-acts">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            disabled=move || {
                                busy.get()
                                    || !context.can_write_area(crate::state::PeerArea::Files)
                                    || !settings_draft.with(|draft| {
                                        draft.as_ref().is_some_and(FormDraft::is_dirty)
                                    })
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
                            class="af-v2-btn af-v2-btn--sm"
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
                <Show when=move || !failure.with(String::is_empty)>
                    <div class="af-fx-panel-alert">
                        <div role="alert" class="af-fx-callout" data-tone="bad">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || tt(context, &failure.get())}
                            </span>
                        </div>
                    </div>
                </Show>
                {move || {
                    settings
                        .error
                        .get()
                        .or_else(|| queue.error.get())
                        .map(|error| {
                            view! {
                                <div class="af-fx-panel-alert">
                                    <div role="alert" class="af-fx-callout" data-tone="bad">
                                        <Icon name=IconName::CircleAlert />
                                        <span class="af-fx-callout-body">
                                            {tt(context, &error.to_string())}
                                        </span>
                                    </div>
                                </div>
                            }
                        })
                }}
                <Show
                    when=move || !queue_rows.with(Vec::is_empty)
                    fallback=move || {
                        view! {
                            <div class="af-fx-queue-empty" role="status">
                                <Icon name=IconName::History class="af-fx-queue-empty-icon" />
                                <span>{move || tt(context, "No events are waiting for delivery")}</span>
                            </div>
                        }
                    }
                >
                    <div
                        class="af-fx-grid-wrap af-fx-queue-grid"
                        data-has-selection=move || {
                            (!selected.with(Value::is_null)).then_some("true")
                        }
                    >
                        <DataGrid
                            label="Queued McBrowser event tasks"
                            columns=vec![
                                GridColumn::new("event_id", "Event"),
                                GridColumn::new("trigger_label", "Trigger"),
                                GridColumn::new("relative_path", "Path").wide(),
                                GridColumn::label("status", "Status"),
                                GridColumn::new("enqueued_at", "Queued at"),
                            ]
                            rows=queue_rows
                            on_select=Callback::new(move |row| selected.set(row))
                            split_footer_hint=true
                        />
                    </div>
                </Show>
            </section>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_translation_key_humanizes_snake_case_identifiers() {
        assert_eq!(trigger_translation_key("file_saved"), "file saved");
        assert_eq!(
            trigger_translation_key("upload_completed"),
            "upload completed"
        );
        assert_eq!(
            trigger_translation_key("  share_created  "),
            "share created"
        );
        assert_eq!(trigger_translation_key(""), "");
    }

    #[test]
    fn audit_trigger_key_maps_known_triggers_and_leaves_unknown_ids_raw() {
        assert_eq!(
            audit_trigger_key("file_saved").as_deref(),
            Some("file saved")
        );
        assert_eq!(
            audit_trigger_key(" share_revoked ").as_deref(),
            Some("share revoked")
        );
        assert_eq!(audit_trigger_key("custom_hook"), None);
        assert_eq!(audit_trigger_key(""), None);
        for id in AUDIT_TRIGGER_IDS {
            assert_eq!(audit_trigger_key(id), Some(id.replace('_', " ")));
        }
    }

    #[test]
    fn with_trigger_label_preserves_raw_trigger_and_adds_display_field() {
        let row = json!({
            "event_id": "evt-1",
            "trigger": "file_saved",
            "status": "queued",
        });
        let enriched = with_trigger_label_value(row, "file saved".to_owned());
        assert_eq!(enriched["trigger"], "file_saved");
        assert_eq!(enriched["trigger_label"], "file saved");
        assert_eq!(enriched["status"], "queued");

        let empty = with_trigger_label_value(json!({"event_id": "evt-2"}), String::new());
        assert!(empty.get("trigger_label").is_none());
    }
}
