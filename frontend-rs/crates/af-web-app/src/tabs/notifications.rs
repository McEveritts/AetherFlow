use super::settings::{
    draft_value, encode, poll_resource, poll_resource_when, text, DraftButtons, DraftCheck,
    DraftInput, DraftSelect, ResourceFeedback, SettingsCallout, SettingsEmpty, SettingsGroup,
};
use crate::state::{app, json_rows, use_api, use_api_when, ApiResource, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{ActionMenu, ConfirmDialog, DataGrid, Modal};
use crate::tabs::GrantInvalidationBoundary;
use af_web_core::{api::ApiClient, draft::FormDraft};
use af_web_ui::{GridColumn, Icon, IconName};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

fn channel_provider_label(kind: &str) -> &str {
    match kind {
        "email" => "Email",
        "discord" => "Discord",
        "slack" => "Slack",
        "gotify" => "Gotify",
        "telegram" => "Telegram",
        "ntfy" => "Ntfy (webhook)",
        "webhook" => "Generic webhook",
        other => other,
    }
}

fn channel_icon(kind: &str) -> IconName {
    match kind {
        "telegram" => IconName::Send,
        "gotify" => IconName::Bell,
        "email" => IconName::Mail,
        _ => IconName::Webhook,
    }
}

fn mask_middle(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() <= 8 {
        return raw.to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 3..].iter().collect();
    format!("{head}…{tail}")
}

/// The delivery target a channel row may show. The API replaces every secret
/// (webhook URL, tokens, password) with a mask, so a target comes only from
/// Telegram's readable chat id; other channels show their provider alone.
fn channel_target(channel: &Value) -> Option<String> {
    if channel["type"] != "telegram" {
        return None;
    }
    let chat = channel["config"]["chat_id"].as_str()?.trim();
    (!chat.is_empty() && !chat.contains('•')).then(|| mask_middle(chat))
}

fn rule_trigger_label(kind: &str) -> &str {
    match kind {
        "service_down" => "Service failure",
        "disk_usage" => "Disk threshold",
        "cpu_usage" => "CPU threshold",
        "memory_usage" => "Memory threshold",
        other => other,
    }
}

fn rule_severity_label(level: &str) -> &str {
    match level {
        "info" => "Info",
        "warning" => "Warning",
        "critical" => "Critical",
        other => other,
    }
}

fn severity_chip_tone(level: &str) -> Option<&'static str> {
    match level.to_ascii_lowercase().as_str() {
        "critical" | "error" | "danger" | "bad" => Some("bad"),
        "warning" | "warn" => Some("warn"),
        "success" | "ok" | "delivered" => Some("ok"),
        _ => None,
    }
}

/// `85`, `87.5` or `-3`: a finite number written as digits with at most one
/// point. `inf`, `NaN`, `1e3` and `+5` are not.
fn is_plain_decimal(value: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let shaped = match unsigned.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(unsigned),
    };
    shaped && value.parse::<f64>().is_ok_and(f64::is_finite)
}

/// A bare number gets the percent sign; a service name or a value that already
/// carries its own unit is shown as stored.
fn format_rule_threshold(condition_type: &str, condition_value: &str) -> String {
    let trimmed = condition_value.trim();
    if condition_type != "service_down" && is_plain_decimal(trimmed) {
        format!("{trimmed}%")
    } else {
        trimmed.to_string()
    }
}

/// An alert rule as the grid shows it: the stored fields plus localized labels.
fn rule_grid_row(context: crate::state::AppContext, mut row: Value) -> Value {
    let condition_type = text(&row, "condition_type");
    let threshold = format_rule_threshold(&condition_type, &text(&row, "condition_value"));
    row["condition_type_label"] = json!(tt(context, rule_trigger_label(&condition_type)));
    row["condition_value_label"] = json!(threshold);
    row["level_label"] = json!(tt(context, rule_severity_label(&text(&row, "level"))));
    row
}

/// The inline switch changes only `enabled`. The endpoint is a partial update:
/// sending the cached row back could undo another admin's edit, or be refused
/// by the name and severity checks.
fn rule_toggle_payload(enabled: bool) -> Value {
    json!({ "enabled": enabled })
}

/// Whether the clicked element is the one that has keyboard focus.
fn is_focused(event: &web_sys::MouseEvent) -> bool {
    let active = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.active_element());
    let target = event
        .current_target()
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok());
    target.is_some() && target == active
}

/// A write disables the switch and rebuilds the grid rows, which drops focus to
/// the page. Hand it back to the same rule's switch, unless the user has since
/// moved to something else.
fn refocus_rule_switch(id: i64) {
    request_animation_frame(move || {
        let Some(document) = web_sys::window().and_then(|window| window.document()) else {
            return;
        };
        if document
            .active_element()
            .is_some_and(|element| element.tag_name() != "BODY")
        {
            return;
        }
        if let Some(element) = document
            .query_selector(&format!("[data-rule-switch=\"{id}\"]"))
            .ok()
            .flatten()
            .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = element.focus();
        }
    });
}

/// A grid cell shown as a status chip; an empty value keeps the default cell.
fn chip_cell(label: String, tone: Option<&'static str>) -> Option<AnyView> {
    (!label.is_empty()).then(|| {
        view! { <span class="af-v2-chip af-v2-chip--sm" data-tone=tone>{label}</span> }.into_any()
    })
}

fn severity_of(row: &Value) -> &str {
    row["level"]
        .as_str()
        .or_else(|| row["severity"].as_str())
        .unwrap_or_default()
}

fn channel_form() -> Value {
    json!({"name":"","type":"discord","webhook_url":"","bot_token":"","chat_id":"","token":"","enabled":true})
}
fn rule_form() -> Value {
    json!({"name":"","condition_type":"service_down","condition_value":"","level":"warning","enabled":true})
}
fn saved_rule(previous_id: Option<i64>, sent: &Value, response: &Value) -> Option<(i64, Value)> {
    let id = previous_id
        .or_else(|| response["id"].as_i64())
        .filter(|id| *id > 0)?;
    let mut baseline = sent.clone();
    if previous_id.is_none() {
        // The create endpoint returns an ID and normalizes these fields;
        // subsequent updates preserve the values in their submitted body.
        baseline["name"] = json!(text(sent, "name").trim());
        baseline["condition_value"] = json!(text(sent, "condition_value").trim());
        let level = text(sent, "level");
        baseline["level"] = json!(if level.trim().is_empty() {
            "warning"
        } else {
            level.trim()
        });
        baseline["enabled"] = json!(true);
    }
    Some((id, baseline))
}
fn validate_rule(value: &Value) -> Result<(), &'static str> {
    let rule = super::contracts::decode::<super::contracts::NotificationRule>(value);
    if rule.name.trim().is_empty() || rule.condition_value.trim().is_empty() {
        return Err("Rule name and condition value are required");
    }
    if rule.condition_type != "service_down"
        && !rule
            .condition_value
            .trim()
            .parse::<f64>()
            .is_ok_and(|v| v.is_finite() && v > 0.0 && v <= 100.0)
    {
        return Err("Choose a percentage threshold between 0 and 100");
    }
    Ok(())
}
/// The stored read state: `read`, `unread`, or whatever status the row reports.
fn read_state(row: &Value) -> &str {
    match &row["read"] {
        Value::Bool(true) => "read",
        Value::Bool(false) => "unread",
        Value::Number(value) => {
            if value.as_u64() == Some(1) {
                "read"
            } else {
                "unread"
            }
        }
        Value::String(value) => match value.as_str() {
            "true" | "1" => "read",
            "false" | "0" => "unread",
            other => other,
        },
        _ => row["status"].as_str().unwrap_or("unread"),
    }
}
/// Unread stands out; a read item is the least important state.
fn read_chip_tone(row: &Value) -> Option<&'static str> {
    (read_state(row) == "unread").then_some("accent")
}
fn notification_row(context: crate::state::AppContext, mut row: Value) -> Value {
    row["level_label"] = json!(tt(context, severity_of(&row)));
    row["read_label"] = json!(tt(context, read_state(&row)));
    row
}
/// Settings → Notifications: recent activity for everyone, plus delivery
/// channels and alert rules for administrators.
#[component]
pub fn NotificationsSettings() -> impl IntoView {
    let context = app();
    let events = use_api("/api/v1/auth/notifications?limit=100&offset=0".to_string());
    poll_resource(events, 15_000);
    let activity = Memo::new(move |_| {
        context.locale.get();
        context.catalog_revision.get();
        let data = events.data.get();
        let rows = if data.is_null() {
            context.notifications.get()
        } else {
            json_rows(&data)
        };
        rows.into_iter()
            .map(|row| notification_row(context, row))
            .collect::<Vec<_>>()
    });
    // Without the settings grant an empty list is not shown as "nothing happened".
    let show_recent =
        move || context.can_read_area(PeerArea::Settings) || !activity.with(Vec::is_empty);
    view! {
        <div class="af-set-sections min-w-0 max-w-full">
            <Show when=move || !context.is_admin()>
                <SettingsCallout tone="accent" class="af-notice af-notice-info">
                    {move || tt(context, "Settings.nonAdminSettings")}
                </SettingsCallout>
            </Show>
            <Show when=move || context.is_admin()>
                <GrantInvalidationBoundary areas=&[PeerArea::Settings]>
                    <NotificationsAdminContent events />
                </GrantInvalidationBoundary>
            </Show>
            <Show when=show_recent>
                <SettingsGroup
                    title="Recent notifications"
                    panel=false
                    tools=ViewFn::from(move || {
                        view! {
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                on:click=move |_| events.refresh()
                                aria-label=move || tt(context, "Refresh activity")
                            >
                                <Icon name=IconName::RefreshCw />
                                <span>{move || tt(context, "Common.refresh")}</span>
                            </button>
                        }
                    })
                >
                    <ResourceFeedback resource=events />
                    <Show when=move || events.loading.get() || !activity.with(Vec::is_empty)>
                        <div class="af-v2-panel af-set-table-panel af-set-recent-grid">
                            <DataGrid
                                label="Recent notifications"
                                columns=vec![
                                    GridColumn::new("created_at", "Time").medium(),
                                    GridColumn::new("title", "Title").medium(),
                                    GridColumn::new("message", "Message").wide(),
                                    GridColumn::new("level_label", "Severity"),
                                    GridColumn::new("read_label", "Read"),
                                ]
                                rows=Signal::derive(move || activity.get())
                                empty_heading_level=5
                                cell_view=Callback::new(|(key, row): (String, Value)| {
                                    match key.as_str() {
                                        "level_label" => {
                                            chip_cell(text(&row, &key), severity_chip_tone(severity_of(&row)))
                                        }
                                        "read_label" => chip_cell(text(&row, &key), read_chip_tone(&row)),
                                        _ => None,
                                    }
                                })
                            />
                        </div>
                    </Show>
                    <Show when=move || {
                        !events.loading.get()
                            && !events.data.with(Value::is_null)
                            && activity.with(Vec::is_empty)
                    }>
                        <GroupEmpty title="No recent notifications" />
                    </Show>
                </SettingsGroup>
            </Show>
        </div>
    }
}

/// An empty group, with its heading one level below the group's `h4`.
#[component]
fn GroupEmpty(title: &'static str) -> impl IntoView {
    view! {
        <div class="af-v2-panel af-set-empty-panel">
            <SettingsEmpty title />
        </div>
    }
}

#[component]
fn NotificationsAdminContent(events: ApiResource) -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let channels = use_api_when(
        can_read_settings,
        "/api/v1/admin/notifications/channels".to_string(),
    );
    let rules = use_api_when(
        can_read_settings,
        "/api/v1/admin/notifications/rules".to_string(),
    );
    poll_resource_when(channels, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Settings)
    });
    poll_resource_when(rules, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Settings)
    });
    let channel = RwSignal::new(FormDraft::new(channel_form()));
    let rule = RwSignal::new(FormDraft::new(rule_form()));
    let channel_open = RwSignal::new(false);
    let rule_open = RwSignal::new(false);
    let rule_id = RwSignal::new(None::<i64>);
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let selected = RwSignal::new(Value::Null);
    let remove = RwSignal::new(false);
    let delivery = RwSignal::new(Vec::<Value>::new());
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        channel_open.set(false);
        rule_open.set(false);
        remove.set(false);
        rule_id.set(None);
        selected.set(Value::Null);
        delivery.set(vec![]);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Settings) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            remove.set(false);
            channel_open.set(false);
            rule_open.set(false);
        }
    });
    Effect::new(move |_| {
        let id = rule_id.get();
        if let Some(id) = id {
            if let Some(value) = rules.data.get()["rules"]
                .as_array()
                .and_then(|values| values.iter().find(|v| v["id"] == id))
                .cloned()
            {
                let baseline = json!({"name":value["name"],"condition_type":value["condition_type"],"condition_value":value["condition_value"],"level":value["level"],"enabled":value["enabled"]});
                rule.update(|d| d.apply_server_refresh(baseline));
            }
        }
    });
    Effect::new(move |_| {
        if !channel_open.get() {
            channel.update(|d| {
                if !d.is_dirty() {
                    d.mark_saved(channel_form());
                }
            });
        }
    });
    let create_channel = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area(crate::state::PeerArea::Settings)
        {
            return;
        }
        let sent = draft_value(channel);
        let kind = text(&sent, "type");
        let mut config = json!({});
        if kind == "telegram" {
            if text(&sent, "bot_token").trim().is_empty()
                || text(&sent, "chat_id").trim().is_empty()
            {
                context.toast(
                    tt(context, "Telegram bot token and chat ID are required"),
                    true,
                );
                return;
            }
            config["bot_token"] = json!(text(&sent, "bot_token").trim());
            config["chat_id"] = json!(text(&sent, "chat_id").trim());
        } else {
            let target = text(&sent, "webhook_url");
            if !url::Url::parse(target.trim()).is_ok_and(|v| matches!(v.scheme(), "http" | "https"))
            {
                context.toast(
                    tt(context, "Enter a valid HTTP or HTTPS delivery URL"),
                    true,
                );
                return;
            }
            config["webhook_url"] = json!(target.trim());
            if kind == "gotify" {
                config["token"] = json!(text(&sent, "token").trim());
            }
            if kind == "ntfy" {
                config["service"] = json!("ntfy");
            }
        }
        if text(&sent, "name").trim().is_empty() {
            context.toast(tt(context, "Channel name is required"), true);
            return;
        }
        let payload = json!({"name":text(&sent,"name").trim(),"type":if kind=="ntfy"{"webhook"}else{&kind},"config":config,"enabled":sent["enabled"]});
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post("/api/v1/admin/notifications/channels", Some(&payload))
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(_) => {
                    let mut has_newer_edits = false;
                    channel.update(|d| {
                        let _ = d.acknowledge_saved(&sent, channel_form());
                        has_newer_edits = d.is_dirty();
                    });
                    if !has_newer_edits {
                        channel_open.set(false);
                    }
                    channels.refresh();
                    context.toast(tt(context, "Delivery channel created"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    let save_rule = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(crate::state::PeerArea::Settings)
        {
            return;
        }
        let sent = draft_value(rule);
        let id = rule_id.get_untracked();
        if let Err(error) = validate_rule(&sent) {
            context.toast(tt(context, error), true);
            return;
        }
        let mut payload = sent.clone();
        if id.is_none() {
            if let Some(fields) = payload.as_object_mut() {
                fields.remove("enabled");
            }
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let path = id
                .map(|id| format!("/api/v1/admin/notifications/rules/{id}"))
                .unwrap_or_else(|| "/api/v1/admin/notifications/rules".into());
            let result = ApiClient
                .request(
                    &path,
                    if id.is_some() { "PUT" } else { "POST" },
                    Some(&payload),
                )
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(response) => {
                    let Some((saved_id, baseline)) = saved_rule(id, &sent, &response) else {
                        // A create succeeded, so retrying POST could duplicate
                        // it. Return to the listing if its identity is missing.
                        rule_open.set(false);
                        rules.refresh();
                        busy_guard.release();
                        context.toast(
                            tt_with(
                                context,
                                "Invalid server response (HTTP {status})",
                                &[("status", "201")],
                            ),
                            true,
                        );
                        return;
                    };
                    let mut has_newer_edits = false;
                    rule.update(|d| {
                        let _ = d.acknowledge_saved(&sent, baseline.clone());
                        has_newer_edits = d.is_dirty();
                    });
                    let mut saved = baseline;
                    saved["id"] = json!(saved_id);
                    if id.is_some() {
                        // Replace the cached row before rule_id can re-enter the
                        // draft effect. Preserve other server fields and rows.
                        let mut cached = rules.data.get_untracked();
                        if !cached.is_object() {
                            cached = json!({});
                        }
                        if !cached["rules"].is_array() {
                            cached["rules"] = json!([]);
                        }
                        if let Some(rows) = cached["rules"].as_array_mut() {
                            if let Some(row) = rows.iter_mut().find(|row| row["id"] == saved_id) {
                                if let (Some(fields), Some(saved_fields)) =
                                    (row.as_object_mut(), saved.as_object())
                                {
                                    fields.extend(saved_fields.clone());
                                }
                            } else {
                                rows.push(saved.clone());
                            }
                        }
                        // commit invalidates old reads before publishing the row
                        // and starts the usual revalidation.
                        rules.commit(cached);
                    }
                    rule_id.set(Some(saved_id));
                    selected.set(saved);
                    if !has_newer_edits {
                        rule_open.set(false);
                    }
                    if id.is_none() {
                        rules.refresh();
                    }
                    context.toast(tt(context, "Alert rule saved"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    let test_channel = move |value: Value| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(crate::state::PeerArea::Settings)
        {
            return;
        }
        let id = text(&value, "id");
        let name = text(&value, "name");
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!("/api/v1/admin/notifications/channels/{}/test", encode(&id)),
                    None,
                )
                .await;
            if delivery.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            let (state, message) = match result {
                Ok(value) => (
                    "delivered",
                    value["message"]
                        .as_str()
                        .unwrap_or("Test delivered")
                        .to_string(),
                ),
                Err(error) => ("failed", error.message),
            };
            context.toast(tt(context, &message.clone()), state == "failed");
            delivery.update(|items|{
                items.insert(0,json!({"channel":name,"status":state,"message":message,"timestamp":js_sys::Date::new_0().to_iso_string().as_string().unwrap_or_default()}));
                items.truncate(100);
            });
            events.refresh();
            busy_guard.release();
        });
    };
    let delete = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(crate::state::PeerArea::Settings)
        {
            return;
        }
        let target = selected.get_untracked();
        let id = text(&target, "id");
        let kind = if target["target_kind"] == "rule" {
            "rules"
        } else {
            "channels"
        };
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .delete(
                    &format!("/api/v1/admin/notifications/{kind}/{}", encode(&id)),
                    None,
                )
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(_) => {
                    remove.set(false);
                    if kind == "rules" {
                        rule_open.set(false);
                        rule_id.set(None);
                    }
                    channels.refresh();
                    rules.refresh();
                    context.toast(tt(context, "Notification configuration removed"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    // `refocus`: the switch had focus, so it gets it back once the write settles.
    let toggle_rule = move |id: Option<i64>, next_enabled: bool, refocus: bool| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(PeerArea::Settings)
        {
            return;
        }
        let Some(id) = id.filter(|id| *id > 0) else {
            return;
        };
        let payload = rule_toggle_payload(next_enabled);
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .request(
                    &format!("/api/v1/admin/notifications/rules/{id}"),
                    "PUT",
                    Some(&payload),
                )
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(_) => {
                    let mut cached = rules.data.get_untracked();
                    if let Some(rows) = cached["rules"].as_array_mut() {
                        if let Some(existing) = rows.iter_mut().find(|item| item["id"] == id) {
                            existing["enabled"] = json!(next_enabled);
                        }
                    }
                    rules.commit(cached);
                    context.toast(tt(context, "Alert rule saved"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
            if refocus {
                refocus_rule_switch(id);
            }
        });
    };
    let open_rule_editor = move |target_id: Value| {
        if busy.get_untracked() {
            return;
        }
        // Display labels are localized; edit the original API record.
        let Some(value) = super::contracts::grid_rows::<super::contracts::NotificationRule>(
            &rules.data.get_untracked()["rules"],
        )
        .into_iter()
        .find(|row| row["id"] == target_id) else {
            return;
        };
        rule_id.set(value["id"].as_i64());
        rule.update(|d| {
            d.mark_saved(json!({
                "name": value["name"],
                "condition_type": value["condition_type"],
                "condition_value": value["condition_value"],
                "level": value["level"],
                "enabled": value["enabled"],
            }))
        });
        selected.set(value);
        rule_open.set(true);
    };
    let channel_rows = Memo::new(move |_| {
        super::contracts::grid_rows::<super::contracts::NotificationChannel>(
            &channels.data.get()["channels"],
        )
    });
    let rule_rows = Memo::new(move |_| {
        context.locale.get();
        context.catalog_revision.get();
        super::contracts::grid_rows::<super::contracts::NotificationRule>(
            &rules.data.get()["rules"],
        )
        .into_iter()
        .map(|row| rule_grid_row(context, row))
        .collect::<Vec<_>>()
    });
    let rule_cell = Callback::new(move |(key, row): (String, Value)| match key.as_str() {
        "level_label" => chip_cell(text(&row, &key), severity_chip_tone(severity_of(&row))),
        "enabled" => {
            let id = row["id"].as_i64();
            let name = text(&row, "name");
            let enabled = row["enabled"] == true;
            Some(
                view! {
                    <div class="af-set-cell-control">
                        <button
                            type="button"
                            role="switch"
                            class="af-btn"
                            data-rule-switch=id
                            aria-checked=if enabled { "true" } else { "false" }
                            aria-label=move || {
                                tt_with(context, "SettingsUi.enableRuleNamed", &[("name", &name)])
                            }
                            disabled=move || {
                                busy.get() || !context.can_write_area(PeerArea::Settings)
                            }
                            title=move || {
                                context
                                    .area_block_reason(PeerArea::Settings, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |event| {
                                // The row opens the editor; the switch must not.
                                event.stop_propagation();
                                context.haptic(6);
                                toggle_rule(id, !enabled, is_focused(&event));
                            }
                        ></button>
                    </div>
                }
                .into_any(),
            )
        }
        _ => None,
    });
    view! {
        <div class="af-set-sections min-w-0 max-w-full">
            // Without the grant these groups would claim "nothing configured";
            // the pane's one callout explains the gate instead.
            <Show when=move || can_read_settings.get()>
                    <SettingsGroup
                        title="Notification channels"
                        panel=false
                        tools=ViewFn::from(move || {
                            view! {
                                <button
                                    type="button"
                                    class="af-btn af-v2-btn af-v2-btn--sm"
                                    data-variant="ghost"
                                    on:click=move |_| {
                                        if can_read_settings.get_untracked() {
                                            channels.refresh();
                                            rules.refresh();
                                        }
                                        events.refresh();
                                    }
                                    aria-label=move || tt(context, "Refresh notifications")
                                >
                                    <Icon name=IconName::RefreshCw />
                                    <span>{move || tt(context, "Common.refresh")}</span>
                                </button>
                                <button
                                    type="button"
                                    class="af-btn af-v2-btn af-v2-btn--sm"
                                    disabled=move || {
                                        busy.get()
                                            || !context.can_write_area(crate::state::PeerArea::Settings)
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(crate::state::PeerArea::Settings, true)
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| channel_open.set(true)
                                >
                                    <Icon name=IconName::Plus />
                                    <span>{move || tt(context, "Add channel")}</span>
                                </button>
                            }
                        })
                    >
                        <ResourceFeedback resource=channels />
                        <Show when=move || !channel_rows.with(Vec::is_empty)>
                            <div class="af-v2-panel af-set-list">
                                {move || {
                                    channel_rows
                                        .get()
                                        .into_iter()
                                        .map(move |channel| {
                                            let test = channel.clone();
                                            let mut target = channel.clone();
                                            target["target_kind"] = json!("channel");
                                            let menu_name = text(&channel, "name");
                                            let kind = text(&channel, "type");
                                            let kind_for_sub = kind.clone();
                                            let enabled = channel["enabled"] == true;
                                            let target_text = channel_target(&channel);
                                            view! {
                                                <div class="af-channel-row af-row af-set-item">
                                                    <span class="af-set-item-mark" aria-hidden="true">
                                                        <Icon name=channel_icon(&kind) />
                                                    </span>
                                                    <div class="af-set-item-body min-w-0">
                                                        <div class="af-set-item-name">
                                                            <h5 class="af-set-channel-name">
                                                                {text(&channel, "name")}
                                                            </h5>
                                                            <span
                                                                class="af-v2-chip af-v2-chip--sm"
                                                                data-tone=enabled.then_some("ok")
                                                            >
                                                                {enabled.then(|| {
                                                                    view! { <span class="af-v2-dot" aria-hidden="true"></span> }
                                                                })}
                                                                {move || tt(
                                                                    context,
                                                                    if enabled { "Enabled" } else { "Disabled" },
                                                                )}
                                                            </span>
                                                        </div>
                                                        <p class="af-set-item-sub">
                                                            <span>
                                                                {move || tt(
                                                                    context,
                                                                    channel_provider_label(&kind_for_sub),
                                                                )}
                                                            </span>
                                                            {target_text.clone().map(|target| {
                                                                view! {
                                                                    <span class="af-set-sep" aria-hidden="true">"·"</span>
                                                                    <span class="af-set-mono">{target}</span>
                                                                }
                                                            })}
                                                        </p>
                                                    </div>
                                                    <div class="af-actions af-actions-end af-set-item-actions">
                                                        <button
                                                            type="button"
                                                            class="af-btn af-v2-btn af-v2-btn--sm"
                                                            disabled=move || {
                                                                busy.get()
                                                                    || !context.can_write_area(
                                                                        crate::state::PeerArea::Settings,
                                                                    )
                                                            }
                                                            title=move || {
                                                                context
                                                                    .area_block_reason(
                                                                        crate::state::PeerArea::Settings,
                                                                        true,
                                                                    )
                                                                    .unwrap_or_default()
                                                            }
                                                            on:click=move |_| test_channel(test.clone())
                                                        >
                                                            {move || tt(context, "Send Test Notification")}
                                                        </button>
                                                        <ActionMenu label=Signal::derive(move || {
                                                            tt_with(context, "More actions for {name}", &[("name", &menu_name)])
                                                        })>
                                                            <button
                                                                type="button"
                                                                class="af-btn"
                                                                data-tone="danger"
                                                                disabled=move || {
                                                                    busy.get()
                                                                        || !context.can_write_area(
                                                                            crate::state::PeerArea::Settings,
                                                                        )
                                                                }
                                                                title=move || {
                                                                    context
                                                                        .area_block_reason(
                                                                            crate::state::PeerArea::Settings,
                                                                            true,
                                                                        )
                                                                        .unwrap_or_default()
                                                                }
                                                                on:click=move |_| {
                                                                    selected.set(target.clone());
                                                                    remove.set(true);
                                                                }
                                                            >
                                                                <Icon name=IconName::Trash />
                                                                <span>{move || tt(context, "Delete channel")}</span>
                                                            </button>
                                                        </ActionMenu>
                                                    </div>
                                                </div>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </div>
                        </Show>
                        <Show when=move || {
                            channels.data.with(|value| value["channels"].is_array())
                                && channel_rows.with(Vec::is_empty)
                        }>
                            <GroupEmpty title="SettingsUi.noChannels" />
                        </Show>
                        <p class="af-set-note">
                            <Icon name=IconName::Info />
                            <span>
                                {move || tt(
                                    context,
                                    "To change a channel, add and test its replacement before deleting the old channel. This server has no channel update API. Email uses an HTTP relay; direct SMTP is unavailable.",
                                )}
                            </span>
                        </p>
                    </SettingsGroup>
                    <SettingsGroup
                        title="Alert rules & event triggers"
                        description="Service failures and CPU, memory, or disk thresholds dispatch to enabled channels. Login anomaly and package lifecycle triggers are not configurable on this server."
                        panel=false
                        tools=ViewFn::from(move || {
                            view! {
                                <button
                                    type="button"
                                    class="af-btn af-v2-btn af-v2-btn--sm"
                                    disabled=move || {
                                        busy.get()
                                            || !context.can_write_area(crate::state::PeerArea::Settings)
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(crate::state::PeerArea::Settings, true)
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| {
                                        rule_id.set(None);
                                        rule.update(|d| d.mark_saved(rule_form()));
                                        rule_open.set(true);
                                    }
                                >
                                    <Icon name=IconName::Plus />
                                    <span>{move || tt(context, "Add alert rule")}</span>
                                </button>
                            }
                        })
                    >
                        <ResourceFeedback resource=rules />
                        <Show when=move || {
                            rules.data.with(|value| value["rules"].is_array())
                        }>
                            <div class="af-v2-panel af-set-table-panel af-set-rules-grid">
                                <div class="af-set-trigger-strip">
                                    {["Service failure", "Disk threshold", "CPU threshold", "Memory threshold"]
                                        .into_iter()
                                        .zip(["service_down", "disk_usage", "cpu_usage", "memory_usage"])
                                        .map(move |(label, kind)| {
                                            view! {
                                                <label class="flex gap-2 items-center">
                                                    <input
                                                        type="checkbox"
                                                        class="obs-checkbox"
                                                        disabled
                                                        prop:checked=move || {
                                                            rules
                                                                .data
                                                                .get()["rules"]
                                                                .as_array()
                                                                .is_some_and(|rows| {
                                                                    rows.iter().any(|r| {
                                                                        r["condition_type"] == kind
                                                                            && r["enabled"] == true
                                                                    })
                                                                })
                                                        }
                                                    />
                                                    <span>{move || tt(context, label)}</span>
                                                </label>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                                <DataGrid
                                    label="Notification alert rules"
                                    columns=vec![
                                        GridColumn::new("name", "Rule").medium(),
                                        // Second, so the switch is on screen on a phone
                                        // before the table scrolls sideways.
                                        GridColumn::new("enabled", "Enabled").narrow(),
                                        GridColumn::new("condition_type_label", "Trigger"),
                                        GridColumn::new("condition_value_label", "Threshold / service"),
                                        GridColumn::new("level_label", "Severity"),
                                    ]
                                    rows=Signal::derive(move || rule_rows.get())
                                    on_select=Callback::new(move |row: Value| {
                                        open_rule_editor(row["id"].clone())
                                    })
                                    cell_view=rule_cell
                                    empty_heading_level=5
                                />
                            </div>
                        </Show>
                        <p class="af-set-note">
                            <Icon name=IconName::Info />
                            <span>
                                {move || tt(
                                    context,
                                    "Select a rule to edit its trigger, threshold, severity, or enabled state.",
                                )}
                            </span>
                        </p>
                    </SettingsGroup>
                    <SettingsGroup
                        title="Notification delivery tests"
                        description="Delivery tests from this view"
                        panel=false
                    >
                        <div class="af-v2-panel af-set-table-panel">
                            <DataGrid
                                label="Notification test delivery log"
                                columns=vec![
                                    GridColumn::new("timestamp", "Time").medium(),
                                    GridColumn::new("channel", "Channel"),
                                    GridColumn::label("status", "Delivery").narrow(),
                                    GridColumn::new("message", "Result").wide(),
                                ]
                                rows=Signal::derive(move || delivery.get().into_iter().map(|mut row| {
                                    for field in ["status", "message"] {
                                        row[field] = json!(tt(context, row[field].as_str().unwrap_or_default()));
                                    }
                                    row
                                }).collect::<Vec<_>>())
                                empty_heading_level=5
                            />
                        </div>
                        <p class="af-set-note">
                            <Icon name=IconName::Info />
                            <span>
                                {move || tt(
                                    context,
                                    "Historical channel delivery receipts are not exposed by this server. The test log above records actual responses from this view.",
                                )}
                            </span>
                        </p>
                    </SettingsGroup>
                </Show>
            <Modal open=channel_open title="Configure delivery channel">
                <div class="af-set-modal-form">
                    <div class="grid sm:grid-cols-2 gap-4">
                        <DraftInput draft=channel field="name" label="Channel name" required=true />
                        <DraftSelect
                            draft=channel
                            field="type"
                            label="Delivery provider"
                            options=vec![
                                ("discord", "Discord"),
                                ("slack", "Slack"),
                                ("telegram", "Telegram"),
                                ("gotify", "Gotify"),
                                ("ntfy", "Ntfy (webhook)"),
                                ("webhook", "Generic webhook"),
                                ("email", "Email relay webhook"),
                            ]
                        />
                        <Show when=move || draft_value(channel)["type"] != "telegram">
                            <DraftInput
                                draft=channel
                                field="webhook_url"
                                label="Delivery URL"
                                kind="url"
                                required=true
                            />
                        </Show>
                        <Show when=move || draft_value(channel)["type"] == "gotify">
                            <DraftInput
                                draft=channel
                                field="token"
                                label="Gotify application token"
                                kind="password"
                            />
                        </Show>
                        <Show when=move || draft_value(channel)["type"] == "telegram">
                            <DraftInput
                                draft=channel
                                field="bot_token"
                                label="Telegram bot token"
                                kind="password"
                                required=true
                            />
                            <DraftInput
                                draft=channel
                                field="chat_id"
                                label="Telegram chat ID"
                                required=true
                            />
                        </Show>
                    </div>
                    <DraftCheck draft=channel field="enabled" label="Enable channel" />
                    <DraftButtons
                        draft=channel
                        busy
                        on_save=create_channel
                        label="Create channel"
                        dialog=true
                    />
                </div>
            </Modal>
            <Modal open=rule_open title="Configure alert rule">
                <div class="af-set-modal-form">
                    <div class="grid sm:grid-cols-2 gap-4">
                        <DraftInput draft=rule field="name" label="Rule name" required=true />
                        <DraftSelect
                            draft=rule
                            field="condition_type"
                            label="Event trigger"
                            options=vec![
                                ("service_down", "Service failure"),
                                ("disk_usage", "Disk threshold"),
                                ("cpu_usage", "CPU threshold"),
                                ("memory_usage", "Memory threshold"),
                            ]
                        />
                        <DraftInput
                            draft=rule
                            field="condition_value"
                            label="Service name or percentage threshold"
                            required=true
                        />
                        <DraftSelect
                            draft=rule
                            field="level"
                            label="Severity"
                            options=vec![
                                ("info", "Info"),
                                ("warning", "Warning"),
                                ("critical", "Critical"),
                            ]
                        />
                    </div>
                    <Show when=move || rule_id.get().is_some()>
                        <DraftCheck draft=rule field="enabled" label="Enable alert rule" />
                    </Show>
                    <DraftButtons
                        draft=rule
                        busy
                        on_save=save_rule
                        label="Save alert rule"
                        dialog=true
                        disabled=Signal::derive(move || {
                            !context.can_write_area(crate::state::PeerArea::Settings)
                        })
                        title=Signal::derive(move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Settings, true)
                                .unwrap_or_default()
                        })
                    />
                    <Show when=move || rule_id.get().is_some()>
                        <div class="af-set-modal-danger">
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                data-tone="danger"
                                disabled=move || {
                                    busy.get()
                                        || !context.can_write_area(crate::state::PeerArea::Settings)
                                }
                                title=move || {
                                    context
                                        .area_block_reason(crate::state::PeerArea::Settings, true)
                                        .unwrap_or_default()
                                }
                                on:click=move |_| {
                                    let mut value = selected.get_untracked();
                                    value["target_kind"] = json!("rule");
                                    selected.set(value);
                                    remove.set(true);
                                }
                            >
                                <Icon name=IconName::Trash />
                                <span>{move || tt(context, "Delete alert rule")}</span>
                            </button>
                        </div>
                    </Show>
                </div>
            </Modal>
            <ConfirmDialog
                open=remove
                title="Delete notification configuration?"
                danger=true
                message="The selected channel or alert rule will be permanently removed."
                busy
                on_confirm=delete
            />
        </div>
    }
}

#[cfg(test)]
mod tests;
