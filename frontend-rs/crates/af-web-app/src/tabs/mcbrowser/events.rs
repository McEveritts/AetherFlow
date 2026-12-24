use super::*;
use af_web_core::models::api_files::{
    AcknowledgeQueueTaskResponse, AuditEventsListResponse, EventQueueListResponse,
    EventQueueStatus, EventSettingsDocument, McBrowserAuditRecord, McBrowserEventTrigger,
    McBrowserQueuedEventTask,
};
use af_web_ui::{Icon, IconName};

fn trigger_translation_key(raw: &str) -> String {
    raw.trim().replace('_', " ")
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

/// The trigger in words. Ids the catalogs do not know are humanized too, so the table never
/// shows snake_case.
fn trigger_label(context: AppContext, trigger: &McBrowserEventTrigger) -> String {
    let key = trigger_translation_key(trigger.as_str());
    if key.is_empty() {
        key
    } else {
        tt(context, &key)
    }
}

/// `DataGrid` shows columns of a JSON object, so the typed row is written out again.
fn audit_grid_row(record: &McBrowserAuditRecord, trigger_label: String) -> Value {
    let mut row = json_body(record);
    row["trigger_label"] = trigger_label.into();
    row
}

/// The task's own columns take the place of the event's in the queue table.
fn queue_grid_row(task: &McBrowserQueuedEventTask, trigger_label: String) -> Value {
    let mut row = json_body(&task.event);
    row["event_id"] = task.event_id.as_str().into();
    row["status"] = task.status.as_str().into();
    row["enqueued_at"] = task.enqueued_at.as_str().into();
    row["acknowledged_at"] = json!(task.acknowledged_at);
    row["trigger_label"] = trigger_label.into();
    row
}

#[component]
pub(super) fn EventsAdmin() -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let status = RwSignal::new(String::new());
    let trigger = RwSignal::new(String::new());
    let user = RwSignal::new(String::new());
    let limit = RwSignal::new("100".to_owned());
    let audit = use_api_typed_when::<Loaded<AuditEventsListResponse>>(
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
    let queue = use_api_typed_when::<Loaded<EventQueueListResponse>>(
        can_read_files,
        Signal::stored(format!("{BASE}/events/queue?limit=100")),
    );
    let settings = use_api_typed_when::<Loaded<EventSettingsDocument>>(
        can_read_files,
        Signal::stored(format!("{BASE}/events/settings")),
    );
    let settings_draft = RwSignal::new(None::<FormDraft<EventSettingsDocument>>);
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let failure = RwSignal::new(String::new());
    let selected = RwSignal::new(None::<McBrowserQueuedEventTask>);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Files);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        settings_draft.set(None);
        selected.set(None);
        failure.set(String::new());
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Files) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
        }
    });
    Effect::new(move |_| {
        let Some(server) = settings.data.with(|settings| (**settings).clone()) else {
            return;
        };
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
        let Some(sent) = draft_value(settings_draft) else {
            return;
        };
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
                .put_typed::<EventSettingsDocument>(
                    &format!("{BASE}/events/settings"),
                    Some(&json_body(&sent)),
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
                Ok(server) => {
                    settings_draft.update(|draft| {
                        if let Some(draft) = draft {
                            let _ = draft.acknowledge_saved(&sent, server);
                        }
                    });
                    queue.refresh();
                    context.toast(tt(context, "Event settings saved"), false);
                }
                Err(error) => {
                    // The settings are saved even when the answer cannot be read.
                    if is_decode_error(&error) {
                        settings.refresh();
                        queue.refresh();
                    }
                    failure.set(error.to_string());
                }
            }
        });
    };
    let acknowledge = move |_| {
        if busy.get_untracked() || !context.can_write_area_untracked(crate::state::PeerArea::Files)
        {
            return;
        }
        let Some(McBrowserQueuedEventTask { event_id: id, .. }) = selected.get_untracked() else {
            return;
        };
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
                .post_typed::<AcknowledgeQueueTaskResponse>(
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
                    selected.set(None);
                    queue.refresh();
                    context.toast(tt(context, "Event acknowledged"), false);
                }
                Err(error) => {
                    // The event is acknowledged even when the answer cannot be read.
                    if is_decode_error(&error) {
                        selected.set(None);
                        queue.refresh();
                    }
                    failure.set(error.to_string());
                }
            }
        });
    };
    let audit_rows = Memo::new(move |_| {
        audit.data.with(|page| {
            page.iter()
                .flat_map(|page| &page.events)
                .map(|record| audit_grid_row(record, trigger_label(context, &record.event.trigger)))
                .collect::<Vec<_>>()
        })
    });
    let queue_rows = Memo::new(move |_| {
        queue.data.with(|page| {
            page.iter()
                .flat_map(|page| &page.tasks)
                .map(|task| queue_grid_row(task, trigger_label(context, &task.event.trigger)))
                .collect::<Vec<_>>()
        })
    });
    let unreadable_events = Signal::derive(move || {
        audit
            .data
            .with(|page| page.as_ref().map_or(0, |page| page.events.unreadable()))
    });
    let unreadable_tasks = Signal::derive(move || {
        queue
            .data
            .with(|page| page.as_ref().map_or(0, |page| page.tasks.unreadable()))
    });
    let select_task = move |row: Value| {
        selected.set(queue.data.with_untracked(|page| {
            page.as_ref()?
                .tasks
                .iter()
                .find(|task| row["event_id"] == task.event_id.as_str())
                .cloned()
        }));
    };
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
                    <Show when=move || {
                        audit.data.with(|page| page.as_ref().is_some_and(|page| page.truncated))
                    }>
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
                <Show when=move || { unreadable_events.get() > 0 }>
                    <div class="af-fx-panel-alert">
                        <UnreadableRows count=unreadable_events />
                    </div>
                </Show>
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
                            prop:checked=move || {
                                draft_value(settings_draft).is_some_and(|settings| settings.enabled)
                            }
                            on:change=move |event| {
                                let enabled = event_target_checked(&event);
                                draft_update(settings_draft, |settings| settings.enabled = enabled);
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
                                    || !selected.with(|task| {
                                        task.as_ref()
                                            .is_some_and(|task| task.status == EventQueueStatus::Queued)
                                    })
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
                <Show when=move || { unreadable_tasks.get() > 0 }>
                    <div class="af-fx-panel-alert">
                        <UnreadableRows count=unreadable_tasks />
                    </div>
                </Show>
                <Show
                    when=move || !queue_rows.with(Vec::is_empty)
                    fallback=move || {
                        view! {
                            <Show when=move || unreadable_tasks.get() == 0>
                                <div class="af-fx-queue-empty" role="status">
                                    <Icon name=IconName::History class="af-fx-queue-empty-icon" />
                                    <span>
                                        {move || tt(context, "No events are waiting for delivery")}
                                    </span>
                                </div>
                            </Show>
                        }
                    }
                >
                    <div
                        class="af-fx-grid-wrap af-fx-queue-grid"
                        data-has-selection=move || {
                            selected.with(Option::is_some).then_some("true")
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
                            on_select=Callback::new(select_task)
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
    fn every_translated_trigger_is_one_the_server_sends() {
        for id in AUDIT_TRIGGER_IDS {
            let trigger = McBrowserEventTrigger::known(id).expect(id);
            assert_eq!(trigger.as_str(), id);
            assert!(audit_trigger_key(id).is_some());
        }
        assert_eq!(audit_trigger_key("something_new"), None);
    }

    #[test]
    fn grid_rows_carry_the_columns_the_tables_show() {
        let event = json!({
            "event_id": "event",
            "timestamp": "2026-12-01T00:00:00Z",
            "user_id": 1,
            "username": "admin",
            "trigger": "file_saved",
            "relative_path": "a.txt",
            "destination_path": null,
            "byte_delta": -3,
        });
        let mut record = event.clone();
        record["status"] = json!("completed");
        record["updated_at"] = json!("2026-12-01T00:00:01Z");
        let row = audit_grid_row(
            &serde_json::from_value(record.clone()).unwrap(),
            "File saved".into(),
        );
        record["trigger_label"] = json!("File saved");
        assert_eq!(row, record);

        let task = json!({
            "queue_id": 7,
            "event_id": "task",
            "status": "queued",
            "event": event,
            "enqueued_at": "2026-12-01T00:00:02Z",
        });
        let row = queue_grid_row(&serde_json::from_value(task).unwrap(), "File saved".into());
        assert_eq!(row["event_id"], "task");
        assert_eq!(row["status"], "queued");
        assert_eq!(row["enqueued_at"], "2026-12-01T00:00:02Z");
        assert_eq!(row["acknowledged_at"], Value::Null);
        assert_eq!(row["relative_path"], "a.txt");
        assert_eq!(row["trigger_label"], "File saved");
    }
}
