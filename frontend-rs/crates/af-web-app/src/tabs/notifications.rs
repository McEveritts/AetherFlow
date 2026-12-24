use super::settings::{
    draft_value, poll_resource, poll_resource_when, text, DraftButtons, DraftCheck, DraftInput,
    DraftSelect, ResourceFeedback, SettingsCallout, SettingsEmpty, SettingsGroup,
};
use crate::state::{app, use_api_typed, use_api_typed_when, ApiResource, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{ActionMenu, ConfirmDialog, DataGrid, Modal};
use crate::tabs::typed_feedback::{feedback_of, is_decode_error};
use crate::tabs::GrantInvalidationBoundary;
use af_models::api_notifications::{
    ChannelConfig, CreateNotificationChannelRequest, CreateNotificationRuleRequest, Notification,
    NotificationAck, NotificationChannel, NotificationChannelsList, NotificationCreated,
    NotificationRule, NotificationRulesList, NotificationsPage, UpdateNotificationRuleRequest,
};
use af_web_core::{
    api::{ApiClient, ApiError},
    draft::FormDraft,
};
use af_web_ui::{GridColumn, Icon, IconName};
use leptos::prelude::*;
use serde::Deserialize;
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
fn channel_target(channel: &NotificationChannel) -> Option<String> {
    if channel.channel_type != "telegram" {
        return None;
    }
    let chat = channel.config.0["chat_id"].as_str()?.trim();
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
fn rule_grid_row(context: crate::state::AppContext, rule: &NotificationRule) -> Value {
    json!({
        "id": rule.id,
        "name": rule.name,
        "enabled": rule.enabled,
        "level": rule.level,
        "condition_type_label": tt(context, rule_trigger_label(&rule.condition_type)),
        "condition_value_label":
            format_rule_threshold(&rule.condition_type, &rule.condition_value),
        "level_label": tt(context, rule_severity_label(&rule.level)),
    })
}

/// The inline switch changes only `enabled`. The endpoint is a partial update:
/// sending the cached row back could undo another admin's edit, or be refused
/// by the name and severity checks.
fn rule_toggle_request(enabled: bool) -> UpdateNotificationRuleRequest {
    UpdateNotificationRuleRequest {
        enabled: Some(enabled),
        ..Default::default()
    }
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

fn channel_form() -> Value {
    json!({"name":"","type":"discord","webhook_url":"","bot_token":"","chat_id":"","token":"","enabled":true})
}

/// The editable part of an alert rule. The editor keeps it as a JSON draft.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RuleForm {
    name: String,
    condition_type: String,
    condition_value: String,
    level: String,
    /// `None` when the server did not say. It is then left as stored.
    enabled: Option<bool>,
}

impl RuleForm {
    fn blank() -> Self {
        Self {
            name: String::new(),
            condition_type: "service_down".into(),
            condition_value: String::new(),
            level: "warning".into(),
            enabled: Some(true),
        }
    }

    fn from_rule(rule: &NotificationRule) -> Self {
        Self {
            name: rule.name.clone(),
            condition_type: rule.condition_type.clone(),
            condition_value: rule.condition_value.clone(),
            level: rule.level.clone(),
            enabled: rule.enabled,
        }
    }

    fn from_draft(draft: &Value) -> Self {
        Self {
            name: text(draft, "name"),
            condition_type: text(draft, "condition_type"),
            condition_value: text(draft, "condition_value"),
            level: text(draft, "level"),
            enabled: draft["enabled"].as_bool(),
        }
    }

    fn to_draft(&self) -> Value {
        json!({
            "name": self.name,
            "condition_type": self.condition_type,
            "condition_value": self.condition_value,
            "level": self.level,
            "enabled": self.enabled,
        })
    }

    /// A new rule always starts enabled, so the request has no such field.
    fn create_request(&self) -> CreateNotificationRuleRequest {
        CreateNotificationRuleRequest {
            name: self.name.clone(),
            condition_type: self.condition_type.clone(),
            condition_value: self.condition_value.clone(),
            level: self.level.clone(),
        }
    }

    fn update_request(&self) -> UpdateNotificationRuleRequest {
        UpdateNotificationRuleRequest {
            name: Some(self.name.clone()),
            condition_type: Some(self.condition_type.clone()),
            condition_value: Some(self.condition_value.clone()),
            level: Some(self.level.clone()),
            enabled: self.enabled,
        }
    }

    /// What the server stores for a new rule: it trims these fields, fills in a
    /// blank severity and enables the rule. An update is stored as sent.
    fn as_created(&self) -> Self {
        let level = self.level.trim();
        Self {
            name: self.name.trim().into(),
            condition_type: self.condition_type.clone(),
            condition_value: self.condition_value.trim().into(),
            level: if level.is_empty() { "warning" } else { level }.into(),
            enabled: Some(true),
        }
    }

    fn apply_to(&self, rule: &mut NotificationRule) {
        rule.name = self.name.clone();
        rule.condition_type = self.condition_type.clone();
        rule.condition_value = self.condition_value.clone();
        rule.level = self.level.clone();
        if self.enabled.is_some() {
            rule.enabled = self.enabled;
        }
    }

    fn validate(&self) -> Result<(), &'static str> {
        let value = self.condition_value.trim();
        if self.name.trim().is_empty() || value.is_empty() {
            return Err("Rule name and condition value are required");
        }
        if self.condition_type != "service_down"
            && !value
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite() && v > 0.0 && v <= 100.0)
        {
            return Err("Choose a percentage threshold between 0 and 100");
        }
        Ok(())
    }
}

/// What the confirmation dialog is about to delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemovalTarget {
    Channel(i64),
    Rule(i64),
}

impl RemovalTarget {
    fn path(self) -> String {
        match self {
            Self::Channel(id) => format!("/api/v1/admin/notifications/channels/{id}"),
            Self::Rule(id) => format!("/api/v1/admin/notifications/rules/{id}"),
        }
    }
}

/// Catalog key of the stored read state.
fn read_state(read: Option<bool>) -> &'static str {
    match read {
        Some(true) => "read",
        Some(false) => "unread",
        None => "Unknown",
    }
}

/// A notification as the grid shows it.
fn notification_row(context: crate::state::AppContext, item: &Notification) -> Value {
    json!({
        "id": item.id,
        "created_at": item.created_at,
        "title": item.title,
        "message": item.message,
        "level": item.level,
        "read": item.read,
        "level_label": tt(context, &item.level),
        "read_label": tt(context, read_state(item.read)),
    })
}

/// Settings → Notifications: recent activity for everyone, plus delivery
/// channels and alert rules for administrators.
#[component]
pub fn NotificationsSettings() -> impl IntoView {
    let context = app();
    let events = use_api_typed::<Option<NotificationsPage>>(Signal::derive(|| {
        "/api/v1/auth/notifications?limit=100&offset=0".to_string()
    }));
    let events_feedback = feedback_of(events);
    poll_resource(events_feedback, 15_000);
    let activity = Memo::new(move |_| {
        context.locale.get();
        context.catalog_revision.get();
        events.data.with(|page| match page {
            Some(page) => page
                .notifications
                .iter()
                .map(|item| notification_row(context, item))
                .collect::<Vec<_>>(),
            // Until this page's own request answers, show what the header has.
            None => context.notifications.with(|rows| {
                rows.iter()
                    .filter_map(|row| Notification::deserialize(row).ok())
                    .map(|item| notification_row(context, &item))
                    .collect()
            }),
        })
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
                    <ResourceFeedback resource=events_feedback />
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
                                            chip_cell(text(&row, &key), severity_chip_tone(&text(&row, "level")))
                                        }
                                        // Unread stands out; a read item is the least important state.
                                        "read_label" => {
                                            chip_cell(text(&row, &key), (row["read"] == false).then_some("accent"))
                                        }
                                        _ => None,
                                    }
                                })
                            />
                        </div>
                    </Show>
                    <Show when=move || {
                        !events.loading.get()
                            && events.data.with(Option::is_some)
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

/// `(state, message)` of a channel test for the log. An answer this build cannot
/// read is no proof of a failed delivery, so its result is unknown.
fn test_outcome(result: Result<NotificationAck, ApiError>) -> (&'static str, String) {
    match result {
        Ok(ack) if ack.message.is_empty() => ("delivered", "Test delivered".into()),
        Ok(ack) => ("delivered", ack.message),
        Err(error) if is_decode_error(&error) => ("unknown", error.message),
        Err(error) => ("failed", error.message),
    }
}

fn find_rule(list: &Option<NotificationRulesList>, id: i64) -> Option<NotificationRule> {
    list.as_ref()?
        .rules
        .iter()
        .find(|rule| rule.id == id)
        .cloned()
}

/// Publish an acknowledged change to one cached rule. The revalidation that
/// `commit` starts brings in everything else.
fn update_cached_rule(
    rules: ApiResource<Option<NotificationRulesList>>,
    id: i64,
    change: impl FnOnce(&mut NotificationRule),
) {
    let mut cached = rules.data.get_untracked();
    if let Some(row) = cached
        .iter_mut()
        .flat_map(|list| &mut list.rules)
        .find(|rule| rule.id == id)
    {
        change(row);
    }
    rules.commit(cached);
}

#[component]
fn NotificationsAdminContent(events: ApiResource<Option<NotificationsPage>>) -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let channels = use_api_typed_when::<Option<NotificationChannelsList>>(
        can_read_settings,
        Signal::derive(|| "/api/v1/admin/notifications/channels".to_string()),
    );
    let rules = use_api_typed_when::<Option<NotificationRulesList>>(
        can_read_settings,
        Signal::derive(|| "/api/v1/admin/notifications/rules".to_string()),
    );
    let channels_feedback = feedback_of(channels);
    let rules_feedback = feedback_of(rules);
    poll_resource_when(channels_feedback, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Settings)
    });
    poll_resource_when(rules_feedback, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Settings)
    });
    let channel = RwSignal::new(FormDraft::new(channel_form()));
    let rule = RwSignal::new(FormDraft::new(RuleForm::blank().to_draft()));
    let channel_open = RwSignal::new(false);
    let rule_open = RwSignal::new(false);
    let rule_id = RwSignal::new(None::<i64>);
    let busy = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let removal = RwSignal::new(None::<RemovalTarget>);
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
        removal.set(None);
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
            if let Some(stored) = rules.data.with(|list| find_rule(list, id)) {
                let baseline = RuleForm::from_rule(&stored).to_draft();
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
        let payload = json!(CreateNotificationChannelRequest {
            name: text(&sent, "name").trim().into(),
            channel_type: if kind == "ntfy" {
                "webhook".into()
            } else {
                kind
            },
            config: ChannelConfig(config),
            enabled: sent["enabled"] == true,
        });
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
                .post_typed::<NotificationCreated>(
                    "/api/v1/admin/notifications/channels",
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
                Err(error) if is_decode_error(&error) => {
                    // The server created something, so sending it again could
                    // duplicate it. The refreshed list shows what exists.
                    channel_open.set(false);
                    channels.refresh();
                    context.toast(tt(context, &error.message), true);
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
        let form = RuleForm::from_draft(&sent);
        if let Err(error) = form.validate() {
            context.toast(tt(context, error), true);
            return;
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
            let result = match id {
                Some(id) => ApiClient
                    .put_typed::<NotificationAck>(
                        &format!("/api/v1/admin/notifications/rules/{id}"),
                        Some(&json!(form.update_request())),
                    )
                    .await
                    .map(|_| Some(id)),
                None => ApiClient
                    .post_typed::<NotificationCreated>(
                        "/api/v1/admin/notifications/rules",
                        Some(&json!(form.create_request())),
                    )
                    .await
                    .map(|created| created.id),
            };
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
                Ok(saved_id) => {
                    let Some(saved_id) = saved_id.filter(|id| *id > 0) else {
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
                    let saved = if id.is_some() {
                        form
                    } else {
                        form.as_created()
                    };
                    let mut has_newer_edits = false;
                    rule.update(|d| {
                        let _ = d.acknowledge_saved(&sent, saved.to_draft());
                        has_newer_edits = d.is_dirty();
                    });
                    if id.is_some() {
                        // Replace the cached row before rule_id can re-enter the
                        // draft effect. commit invalidates old reads before
                        // publishing the row and starts the usual revalidation.
                        update_cached_rule(rules, saved_id, |row| saved.apply_to(row));
                    }
                    rule_id.set(Some(saved_id));
                    if !has_newer_edits {
                        rule_open.set(false);
                    }
                    if id.is_none() {
                        rules.refresh();
                    }
                    context.toast(tt(context, "Alert rule saved"), false);
                }
                Err(error) if is_decode_error(&error) => {
                    rule_open.set(false);
                    rules.refresh();
                    context.toast(tt(context, &error.message), true);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    let test_channel = move |id: i64, name: String| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(crate::state::PeerArea::Settings)
        {
            return;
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
            let result = ApiClient
                .post_typed::<NotificationAck>(
                    &format!("/api/v1/admin/notifications/channels/{id}/test"),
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
            let (state, message) = test_outcome(result);
            context.toast(tt(context, &message), state != "delivered");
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
        let Some(target) = removal.get_untracked() else {
            return;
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
                .delete_typed::<NotificationAck>(&target.path(), None)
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
            // An unreadable answer still means that the server did it.
            if result.as_ref().err().is_none_or(is_decode_error) {
                remove.set(false);
                if matches!(target, RemovalTarget::Rule(_)) {
                    rule_open.set(false);
                    rule_id.set(None);
                }
                channels.refresh();
                rules.refresh();
            }
            match result {
                Ok(_) => context.toast(tt(context, "Notification configuration removed"), false),
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    // `refocus`: the switch had focus, so it gets it back once the write settles.
    let toggle_rule = move |id: i64, next_enabled: bool, refocus: bool| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(PeerArea::Settings)
        {
            return;
        }
        let payload = json!(rule_toggle_request(next_enabled));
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
                .put_typed::<NotificationAck>(
                    &format!("/api/v1/admin/notifications/rules/{id}"),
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
                    update_cached_rule(rules, id, |row| row.enabled = Some(next_enabled));
                    context.toast(tt(context, "Alert rule saved"), false);
                }
                Err(error) => {
                    if is_decode_error(&error) {
                        rules.refresh();
                    }
                    context.toast(tt(context, &error.message), true);
                }
            }
            busy_guard.release();
            if refocus {
                refocus_rule_switch(id);
            }
        });
    };
    let open_rule_editor = move |id: i64| {
        if busy.get_untracked() {
            return;
        }
        // Display labels are localized; edit the original API record.
        let Some(stored) = rules.data.with_untracked(|list| find_rule(list, id)) else {
            return;
        };
        rule_id.set(Some(id));
        rule.update(|d| d.mark_saved(RuleForm::from_rule(&stored).to_draft()));
        rule_open.set(true);
    };
    let channel_rows = Memo::new(move |_| {
        channels
            .data
            .with(|list| list.as_ref().map(|list| list.channels.clone()))
            .unwrap_or_default()
    });
    let rule_rows = Memo::new(move |_| {
        context.locale.get();
        context.catalog_revision.get();
        rules.data.with(|list| {
            list.iter()
                .flat_map(|list| &list.rules)
                .map(|row| rule_grid_row(context, row))
                .collect::<Vec<_>>()
        })
    });
    let rule_cell = Callback::new(move |(key, row): (String, Value)| match key.as_str() {
        "level_label" => chip_cell(text(&row, &key), severity_chip_tone(&text(&row, "level"))),
        "enabled" => {
            let id = row["id"].as_i64()?;
            let Some(enabled) = row["enabled"].as_bool() else {
                return chip_cell(tt(context, "Unknown"), None);
            };
            let name = text(&row, "name");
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
                        <ResourceFeedback resource=channels_feedback />
                        <Show when=move || !channel_rows.with(Vec::is_empty)>
                            <div class="af-v2-panel af-set-list">
                                {move || {
                                    channel_rows
                                        .get()
                                        .into_iter()
                                        .map(move |channel| {
                                            let id = channel.id;
                                            let target_text = channel_target(&channel);
                                            let enabled = channel.enabled;
                                            let kind = channel.channel_type;
                                            let test_name = channel.name.clone();
                                            let menu_name = channel.name.clone();
                                            view! {
                                                <div class="af-channel-row af-row af-set-item">
                                                    <span class="af-set-item-mark" aria-hidden="true">
                                                        <Icon name=channel_icon(&kind) />
                                                    </span>
                                                    <div class="af-set-item-body min-w-0">
                                                        <div class="af-set-item-name">
                                                            <h5 class="af-set-channel-name">
                                                                {channel.name}
                                                            </h5>
                                                            <span
                                                                class="af-v2-chip af-v2-chip--sm"
                                                                data-tone=(enabled == Some(true)).then_some("ok")
                                                            >
                                                                {(enabled == Some(true)).then(|| {
                                                                    view! { <span class="af-v2-dot" aria-hidden="true"></span> }
                                                                })}
                                                                {move || tt(
                                                                    context,
                                                                    match enabled {
                                                                        Some(true) => "Enabled",
                                                                        Some(false) => "Disabled",
                                                                        None => "Unknown",
                                                                    },
                                                                )}
                                                            </span>
                                                        </div>
                                                        <p class="af-set-item-sub">
                                                            <span>
                                                                {move || tt(
                                                                    context,
                                                                    channel_provider_label(&kind),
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
                                                            on:click=move |_| test_channel(id, test_name.clone())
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
                                                                    removal.set(Some(RemovalTarget::Channel(id)));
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
                            channels.data.with(Option::is_some)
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
                                        rule.update(|d| d.mark_saved(RuleForm::blank().to_draft()));
                                        rule_open.set(true);
                                    }
                                >
                                    <Icon name=IconName::Plus />
                                    <span>{move || tt(context, "Add alert rule")}</span>
                                </button>
                            }
                        })
                    >
                        <ResourceFeedback resource=rules_feedback />
                        <Show when=move || {
                            rules.data.with(Option::is_some)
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
                                                            rules.data.with(|list| {
                                                                list.iter().flat_map(|list| &list.rules).any(|rule| {
                                                                    rule.condition_type == kind
                                                                        && rule.enabled == Some(true)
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
                                        if let Some(id) = row["id"].as_i64() {
                                            open_rule_editor(id);
                                        }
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
                                    if let Some(id) = rule_id.get_untracked() {
                                        removal.set(Some(RemovalTarget::Rule(id)));
                                        remove.set(true);
                                    }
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
