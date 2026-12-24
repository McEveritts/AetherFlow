use super::*;
use crate::state::PeerArea;
use af_web_core::models::api_files::{PathRule, RuleExpression};
use af_web_ui::{Icon, IconName};
use serde::{de::DeserializeOwned, Serialize};

const POLICY_READ_REQS: [(PeerArea, bool); 2] =
    [(PeerArea::Files, false), (PeerArea::Users, false)];
const POLICY_WRITE_REQS: [(PeerArea, bool); 2] = [(PeerArea::Files, true), (PeerArea::Users, true)];
const POLICY_AREAS: [PeerArea; 2] = [PeerArea::Files, PeerArea::Users];

type PermissionField = fn(&mut PolicyPermissions) -> &mut Option<bool>;
const PERMISSIONS: [(&str, PermissionField); 8] = [
    ("read", |permissions| &mut permissions.read),
    ("create", |permissions| &mut permissions.create),
    ("rename", |permissions| &mut permissions.rename),
    ("modify", |permissions| &mut permissions.modify),
    ("delete", |permissions| &mut permissions.delete),
    ("share", |permissions| &mut permissions.share),
    ("download", |permissions| &mut permissions.download),
    ("execute", |permissions| &mut permissions.execute),
];

pub(super) fn initial_policy_target(is_remote: bool, user: Option<&Value>) -> String {
    if is_remote {
        return String::new();
    }
    user.and_then(|user| user["id"].as_u64())
        .map(|id| id.to_string())
        .unwrap_or_default()
}

pub(super) fn should_auto_load_policy(
    is_remote: bool,
    is_admin: bool,
    can_read_policy: bool,
    target: &str,
) -> bool {
    !is_remote
        && is_admin
        && can_read_policy
        && target.parse::<u64>().ok().filter(|id| *id > 0).is_some()
}

/// The document as edited so far, or `None` until it is loaded.
pub(super) fn draft_value<T>(draft: RwSignal<Option<FormDraft<T>>>) -> Option<T>
where
    T: Serialize + DeserializeOwned + Clone + Send + Sync + 'static,
{
    draft.with(|draft| draft.as_ref().and_then(|draft| draft.value().ok()))
}

/// Lets `change` edit the document and records every field it changed, so that a refresh or
/// a save in flight keeps the other fields as the server has them.
pub(super) fn draft_update<T>(draft: RwSignal<Option<FormDraft<T>>>, change: impl FnOnce(&mut T))
where
    T: Serialize + DeserializeOwned + Clone + Send + Sync + 'static,
{
    draft.update(|draft| {
        if let Some(draft) = draft {
            let _ = record_change(draft, change);
        }
    });
}

fn record_change<T>(draft: &mut FormDraft<T>, change: impl FnOnce(&mut T)) -> Result<(), String>
where
    T: Serialize + DeserializeOwned + Clone,
{
    let mut document = draft.value().map_err(|error| error.to_string())?;
    let before = serde_json::to_value(&document).map_err(|error| error.to_string())?;
    change(&mut document);
    let after = serde_json::to_value(&document).map_err(|error| error.to_string())?;
    let mut edits = Vec::new();
    changed_fields(String::new(), &before, &after, &mut edits);
    edits
        .into_iter()
        .try_for_each(|(field, value)| draft.edit(&field, value))
}

/// The fields that differ, as JSON pointers. A list counts as one field, and so does an
/// object that gained or lost a key: a draft can only edit fields that exist.
fn changed_fields(path: String, before: &Value, after: &Value, edits: &mut Vec<(String, Value)>) {
    if before == after {
        return;
    }
    match (before, after) {
        (Value::Object(before), Value::Object(after)) if before.keys().eq(after.keys()) => {
            for ((key, before), after) in before.iter().zip(after.values()) {
                changed_fields(format!("{path}/{key}"), before, after, edits);
            }
        }
        _ => edits.push((path, after.clone())),
    }
}

/// Turning an expression on starts with one that matches everything; turning it off removes it.
fn set_rule_regex(rule: &mut PathRule, regex: bool) {
    rule.regex = regex;
    if !regex {
        rule.regexp = None;
    } else if rule.regexp.is_none() {
        rule.regexp = Some(RuleExpression {
            raw: ".*".into(),
            ..RuleExpression::default()
        });
    }
}
#[derive(Clone, Copy)]
pub(super) struct PolicyForm {
    pub(super) target: RwSignal<String>,
    pub(super) loaded: RwSignal<String>,
    pub(super) draft: RwSignal<Option<FormDraft<PolicyDocument>>>,
    pub(super) busy: RwSignal<bool>,
    pub(super) saving: RwSignal<bool>,
    pub(super) failure: RwSignal<String>,
    pub(super) ticket: RwSignal<u64>,
}
impl PolicyForm {
    pub(super) fn dirty(self) -> bool {
        self.draft
            .with(|draft| draft.as_ref().is_some_and(FormDraft::is_dirty))
    }
    /// Reads one rule of the edited policy; `None` when it has been removed.
    fn rule<T>(self, index: usize, read: impl FnOnce(&PathRule) -> T) -> Option<T> {
        draft_value(self.draft)?.rules.get(index).map(read)
    }
    fn edit_rule(self, index: usize, change: impl FnOnce(&mut PathRule)) {
        draft_update(self.draft, |policy| {
            if let Some(rule) = policy.rules.get_mut(index) {
                change(rule);
            }
        });
    }
    pub(super) fn clear_state(self) {
        self.ticket
            .update(|ticket| *ticket = ticket.wrapping_add(1));
        self.busy.set(false);
        self.saving.set(false);
        self.draft.set(None);
        self.loaded.set(String::new());
        self.failure.set(String::new());
    }
    pub(super) fn cancel_save(self) {
        if self.saving.get_untracked() {
            self.ticket
                .update(|ticket| *ticket = ticket.wrapping_add(1));
            self.busy.set(false);
            self.saving.set(false);
        }
    }
    pub(super) fn load(self) {
        let context = app();
        if self.busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_all_areas_untracked(&POLICY_READ_REQS)
        {
            return;
        }
        let target = self.target.get_untracked().trim().to_string();
        if target.parse::<u64>().ok().filter(|id| *id > 0).is_none() {
            self.failure.set("Enter a positive user ID.".into());
            return;
        }
        self.saving.set(false);
        self.busy.set(true);
        self.failure.set(String::new());
        self.ticket
            .update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = self.ticket.get_untracked();
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let grant_epoch = context.areas_revocation_epoch_untracked(&POLICY_AREAS);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(self.busy, self.ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .get_typed::<PolicyDocument>(&format!("{BASE}/policy/{}", encode(&target)))
                .await;
            if self.ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.areas_revocation_epoch_untracked(&POLICY_AREAS) != grant_epoch
                || !context.is_admin_untracked()
                || !context.can_all_areas_untracked(&POLICY_READ_REQS)
            {
                return;
            }
            busy_guard.release();
            match result {
                Ok(server) => {
                    if self.loaded.get_untracked() == target {
                        self.draft.update(|draft| {
                            if let Some(draft) = draft {
                                draft.apply_server_refresh(server);
                            } else {
                                *draft = Some(FormDraft::new(server));
                            }
                        });
                    } else {
                        self.draft.set(Some(FormDraft::new(server)));
                    }
                    self.loaded.set(target);
                }
                Err(failure) => {
                    if !matches!(
                        failure.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) {
                        self.failure.set(failure.to_string());
                    }
                }
            }
        });
    }
    pub(super) fn save(self) {
        let context = app();
        if self.busy.get_untracked()
            || !self.dirty()
            || !context.is_admin_untracked()
            || !context.can_all_areas_untracked(&POLICY_WRITE_REQS)
        {
            return;
        }
        let target = self.loaded.get_untracked().trim().to_string();
        if target.parse::<u64>().ok().filter(|id| *id > 0).is_none() {
            self.failure.set("Enter a positive user ID.".into());
            return;
        }
        let Some(policy) = draft_value(self.draft) else {
            return;
        };
        if let Err(message) = relative_path(&policy.scope, true) {
            self.failure.set(message);
            return;
        }
        if policy.rules.len() > 256 {
            self.failure
                .set("A policy may contain at most 256 rules.".into());
            return;
        }
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let grant_epoch = context.areas_revocation_epoch_untracked(&POLICY_AREAS);
        self.ticket
            .update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = self.ticket.get_untracked();
        self.saving.set(true);
        self.busy.set(true);
        self.failure.set(String::new());
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(self.busy, self.ticket, ticket);
        let mut saving_guard =
            crate::tabs::busy::BusyGuard::for_generation(self.saving, self.ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .put_typed::<PolicyDocument>(
                    &format!("{BASE}/policy/{}", encode(&target)),
                    Some(&json_body(&policy)),
                )
                .await;
            if self.ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.areas_revocation_epoch_untracked(&POLICY_AREAS) != grant_epoch
                || !context.is_admin_untracked()
                || !context.can_all_areas_untracked(&POLICY_WRITE_REQS)
            {
                return;
            }
            saving_guard.release();
            busy_guard.release();
            match result {
                Ok(server) => {
                    self.draft.update(|draft| {
                        if let Some(draft) = draft {
                            let _ = draft.acknowledge_saved(&policy, server);
                        }
                    });
                    context.toast(tt(context, "Storage policy saved"), false);
                }
                Err(failure) => {
                    if !matches!(
                        failure.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) {
                        self.failure.set(failure.to_string());
                    }
                }
            }
        });
    }
}
#[component]
pub(super) fn PolicyAdmin() -> impl IntoView {
    let context = app();
    let initial = context
        .user
        .with_untracked(|user| initial_policy_target(context.is_remote_untracked(), user.as_ref()));
    let form = PolicyForm {
        target: RwSignal::new(initial),
        loaded: RwSignal::new(String::new()),
        draft: RwSignal::new(None),
        busy: RwSignal::new(false),
        saving: RwSignal::new(false),
        failure: RwSignal::new(String::new()),
        ticket: RwSignal::new(0),
    };
    let switch = RwSignal::new(false);
    let reset = RwSignal::new(false);
    let unload = StoredValue::new_local(web_sys::window().map(|window| {
        EventListener::new(&window, "beforeunload", move |event| {
            if form
                .draft
                .with_untracked(|draft| draft.as_ref().is_some_and(FormDraft::is_dirty))
            {
                event.prevent_default();
                let _ = js_sys::Reflect::set(
                    event.as_ref(),
                    &JsValue::from_str("returnValue"),
                    &JsValue::from_str(""),
                );
            }
        })
    }));
    on_cleanup(move || unload.set_value(None));
    let can_read_policy =
        Signal::derive(move || context.is_admin() && context.can_all_areas(&POLICY_READ_REQS));
    let can_write_policy =
        Signal::derive(move || context.is_admin() && context.can_all_areas(&POLICY_WRITE_REQS));
    let can_edit_now = move || {
        !form.busy.get_untracked()
            && context.is_admin_untracked()
            && context.can_all_areas_untracked(&POLICY_WRITE_REQS)
    };
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        form.clear_state();
        switch.set(false);
        reset.set(false);
        let is_remote = context.is_remote_untracked();
        let next_target = context
            .user
            .with_untracked(|user| initial_policy_target(is_remote, user.as_ref()));
        form.target.set(next_target.clone());
        if should_auto_load_policy(
            is_remote,
            context.is_admin_untracked(),
            can_read_policy.get_untracked(),
            &next_target,
        ) {
            form.load();
        }
    });
    Effect::new(move |_| {
        let readable = can_read_policy.get();
        let _ = context.areas_revocation_epoch(&POLICY_AREAS);
        if !readable {
            form.clear_state();
            switch.set(false);
            reset.set(false);
        }
    });
    Effect::new(move |_| {
        if !can_write_policy.get() {
            form.cancel_save();
            reset.set(false);
        }
    });
    let rule_count = move || draft_value(form.draft).map_or(0, |policy| policy.rules.len());
    view! {
        <section class="af-fx-sec af-fx-pol-sec">
            <div class="af-fx-head af-fx-pol-head">
                <h2 class="af-fx-sec-title">
                    {move || tt(context, "McBrowser.storagePolicyTitle")}
                </h2>
                <span class="af-fx-meta">
                    {move || tt(context, "Per-user scope, permissions and ordered path rules")}
                </span>
            </div>
            {move || {
                context
                    .areas_block_reason(&POLICY_READ_REQS)
                    .or_else(|| context.areas_block_reason(&POLICY_WRITE_REQS))
                    .map(|reason| {
                        view! {
                            <div
                                role="status"
                                data-testid="mcbrowser-policy-access-note"
                                class="af-fx-callout"
                                data-tone="warn"
                            >
                                <Icon name=IconName::CircleAlert />
                                <span class="af-fx-callout-body">{reason}</span>
                            </div>
                        }
                    })
            }}
            <Show when=move || !form.failure.with(String::is_empty)>
                <div role="alert" class="af-fx-callout" data-tone="bad">
                    <Icon name=IconName::CircleAlert />
                    <span class="af-fx-callout-body">
                        {move || tt(context, &form.failure.get())}
                    </span>
                </div>
            </Show>
            <div class="af-v2-panel af-fx-panel af-fx-pol-wrap">
                <div class="af-fx-pol-bar">
                    <label class="af-fx-field af-fx-pol-target">
                        <span class="af-fx-field-label">
                            {move || tt(context, "Target user ID")}
                        </span>
                        <input
                            type="number"
                            min="1"
                            class="af-v2-input af-fx-num"
                            prop:value=move || form.target.get()
                            disabled=move || form.busy.get() || !can_read_policy.get()
                            on:input=move |event| form.target.set(event_target_value(&event))
                        />
                    </label>
                    <button
                        type="button"
                        class="af-v2-btn"
                        disabled=move || form.busy.get() || !can_read_policy.get()
                        title=move || {
                            context
                                .areas_block_reason(&POLICY_READ_REQS)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if form.dirty()
                                && form.target.get_untracked() != form.loaded.get_untracked()
                            {
                                switch.set(true);
                            } else {
                                form.load();
                            }
                        }
                    >
                        <Icon name=IconName::RefreshCw />
                        <span>{move || tt(context, "Load / refresh policy")}</span>
                    </button>
                    <Show when=move || form.draft.with(Option::is_some)>
                        <span class="af-fx-pol-state">
                            <span>
                                {move || tt_with(
                                    context,
                                    "Editing user {id}{dirty}",
                                    &[("id", &form.loaded.get()), ("dirty", "")],
                                )}
                            </span>
                            <Show when=move || form.dirty()>
                                <span
                                    class="af-v2-chip af-v2-chip--sm af-fx-pol-chip"
                                    data-tone="warn"
                                    role="status"
                                >
                                    {move || tt(context, "Common.unsavedChanges")}
                                </span>
                            </Show>
                        </span>
                    </Show>
                </div>
                <Show when=move || form.draft.with(Option::is_some)>
                    <div class="af-fx-pol-grid">
                        <div class="af-fx-pol-col">
                            <h3>{move || tt(context, "Access")}</h3>
                            <label class="af-fx-field">
                                <span class="af-fx-field-label">
                                    {move || tt(context, "Storage scope (relative path)")}
                                </span>
                                <input
                                    class="af-v2-input af-v2-input--mono af-fx-mono"
                                    disabled=move || form.busy.get() || !can_write_policy.get()
                                    prop:value=move || {
                                        draft_value(form.draft)
                                            .map(|policy| policy.scope)
                                            .unwrap_or_default()
                                    }
                                    on:input=move |event| {
                                        if can_edit_now() {
                                            let scope = event_target_value(&event);
                                            draft_update(form.draft, |policy| policy.scope = scope);
                                        }
                                    }
                                />
                            </label>
                            <div class="af-fx-perm-grid">
                                {PERMISSIONS
                                    .into_iter()
                                    .map(|(key, permission)| {
                                        view! {
                                            <label class="af-fx-check af-fx-perm-ck">
                                                <input
                                                    type="checkbox"
                                                    class="af-fx-cb"
                                                    disabled=move || {
                                                        form.busy.get() || !can_write_policy.get()
                                                    }
                                                    prop:checked=move || {
                                                        draft_value(form.draft)
                                                            .and_then(|mut policy| {
                                                                *permission(&mut policy.permissions)
                                                            })
                                                            == Some(true)
                                                    }
                                                    on:change=move |event| {
                                                        if can_edit_now() {
                                                            let allowed = event_target_checked(&event);
                                                            draft_update(form.draft, |policy| {
                                                                *permission(&mut policy.permissions) =
                                                                    Some(allowed);
                                                            });
                                                        }
                                                    }
                                                />
                                                <span class="af-fx-cap">
                                                    {move || tt(context, key)}
                                                </span>
                                            </label>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                        </div>
                        <div class="af-fx-pol-col">
                            <h3>{move || tt(context, "Path rules")}</h3>
                            <p class="af-fx-pol-sub">
                                {move || match rule_count() {
                                    0 => tt(context, "No path rules configured."),
                                    1 => tt(context, "1 rule, applied in order."),
                                    count => tt_with(
                                        context,
                                        "{count} rules, applied in this order.",
                                        &[("count", &count.to_string())],
                                    ),
                                }}
                            </p>
                            <div class="af-fx-rule-list">
                                <For
                                    each=move || {
                                        (0..rule_count()).collect::<Vec<_>>()
                                    }
                                    key=|index| *index
                                    children=move |index| {
                                        view! {
                                            <div class="af-fx-rule">
                                                <span class="af-fx-rule-ix af-fx-num" aria-hidden="true">
                                                    {index + 1}
                                                </span>
                                                <input
                                                    class="af-v2-input af-v2-input--mono af-fx-mono af-fx-rule-path"
                                                    aria-label=move || tt_with(
                                                        context,
                                                        "Rule {count}: path prefix",
                                                        &[("count", &(index + 1).to_string())],
                                                    )
                                                    placeholder=move || tt(context, "Path prefix")
                                                    disabled=move || {
                                                        form.busy.get() || !can_write_policy.get()
                                                    }
                                                    prop:value=move || {
                                                        form.rule(index, |rule| rule.path.clone())
                                                            .unwrap_or_default()
                                                    }
                                                    on:input=move |event| {
                                                        if can_edit_now() {
                                                            let path = event_target_value(&event);
                                                            form.edit_rule(index, |rule| rule.path = path);
                                                        }
                                                    }
                                                />
                                                <div class="af-fx-rule-flags">
                                                    <label class="af-fx-check af-fx-rule-ck">
                                                        <input
                                                            type="checkbox"
                                                            class="af-fx-cb"
                                                            disabled=move || {
                                                                form.busy.get() || !can_write_policy.get()
                                                            }
                                                            prop:checked=move || {
                                                                form.rule(index, |rule| rule.allow)
                                                                    == Some(true)
                                                            }
                                                            on:change=move |event| {
                                                                if can_edit_now() {
                                                                    let checked =
                                                                        event_target_checked(&event);
                                                                    form.edit_rule(
                                                                        index,
                                                                        |rule| rule.allow = checked,
                                                                    );
                                                                }
                                                            }
                                                        />
                                                        <span>{move || tt(context, "Allow")}</span>
                                                    </label>
                                                    <label class="af-fx-check af-fx-rule-ck">
                                                        <input
                                                            type="checkbox"
                                                            class="af-fx-cb"
                                                            disabled=move || {
                                                                form.busy.get() || !can_write_policy.get()
                                                            }
                                                            prop:checked=move || {
                                                                form.rule(index, |rule| rule.regex)
                                                                    == Some(true)
                                                            }
                                                            on:change=move |event| {
                                                                if can_edit_now() {
                                                                    let checked =
                                                                        event_target_checked(&event);
                                                                    form.edit_rule(
                                                                        index,
                                                                        |rule| set_rule_regex(rule, checked),
                                                                    );
                                                                }
                                                            }
                                                        />
                                                        <span>
                                                            {move || tt(context, "Regular expression")}
                                                        </span>
                                                    </label>
                                                </div>
                                                <div class="af-fx-rule-act">
                                                    <ActionMenu icon_trigger=true label=Signal::derive(move || {
                                                        let name = format!(
                                                            "{} {}",
                                                            tt(context, "Rule"),
                                                            index + 1
                                                        );
                                                        tt_with(
                                                            context,
                                                            "More actions for {name}",
                                                            &[("name", &name)],
                                                        )
                                                    })>
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            disabled=move || {
                                                                index == 0
                                                                    || form.busy.get()
                                                                    || !can_write_policy.get()
                                                            }
                                                            on:click=move |_| {
                                                                if !can_edit_now() {
                                                                    return;
                                                                }
                                                                draft_update(form.draft, |policy| {
                                                                    let rules = &mut policy.rules;
                                                                    if index > 0 && index < rules.len() {
                                                                        rules.swap(index, index - 1);
                                                                    }
                                                                });
                                                            }
                                                        >
                                                            {move || tt(context, "Move up")}
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            disabled=move || {
                                                                form.busy.get()
                                                                    || !can_write_policy.get()
                                                                    || index + 1 >= rule_count()
                                                            }
                                                            on:click=move |_| {
                                                                if !can_edit_now() {
                                                                    return;
                                                                }
                                                                draft_update(form.draft, |policy| {
                                                                    let rules = &mut policy.rules;
                                                                    if index + 1 < rules.len() {
                                                                        rules.swap(index, index + 1);
                                                                    }
                                                                });
                                                            }
                                                        >
                                                            {move || tt(context, "Move down")}
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            data-tone="danger"
                                                            disabled=move || {
                                                                form.busy.get()
                                                                    || !can_write_policy.get()
                                                            }
                                                            on:click=move |_| {
                                                                if !can_edit_now() {
                                                                    return;
                                                                }
                                                                draft_update(form.draft, |policy| {
                                                                    let rules = &mut policy.rules;
                                                                    if index < rules.len() {
                                                                        rules.remove(index);
                                                                    }
                                                                });
                                                            }
                                                        >
                                                            {move || tt(context, "Remove")}
                                                        </button>
                                                    </ActionMenu>
                                                </div>
                                                <Show when=move || {
                                                    form.rule(index, |rule| rule.regex) == Some(true)
                                                }>
                                                    <label class="af-fx-field af-fx-rule-rx">
                                                        <span class="af-fx-field-label">
                                                            {move || tt(context, "Regex expression")}
                                                        </span>
                                                        <input
                                                            class="af-v2-input af-v2-input--mono af-fx-mono"
                                                            disabled=move || {
                                                                form.busy.get()
                                                                    || !can_write_policy.get()
                                                            }
                                                            prop:value=move || {
                                                                form.rule(index, |rule| {
                                                                    rule.regexp
                                                                        .as_ref()
                                                                        .map(|regexp| regexp.raw.clone())
                                                                })
                                                                .flatten()
                                                                .unwrap_or_default()
                                                            }
                                                            on:input=move |event| {
                                                                if can_edit_now() {
                                                                    let raw = event_target_value(&event);
                                                                    form.edit_rule(index, |rule| {
                                                                        rule.regexp
                                                                            .get_or_insert_default()
                                                                            .raw = raw;
                                                                    });
                                                                }
                                                            }
                                                        />
                                                    </label>
                                                </Show>
                                            </div>
                                        }
                                    }
                                />
                            </div>
                            <div class="af-fx-rule-add">
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    data-variant="ghost"
                                    disabled=move || {
                                        form.busy.get()
                                            || !can_write_policy.get()
                                            || rule_count() >= 256
                                    }
                                    title=move || {
                                        context
                                            .areas_block_reason(&POLICY_WRITE_REQS)
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| {
                                        if !can_edit_now() {
                                            return;
                                        }
                                        draft_update(form.draft, |policy| {
                                            policy.rules.push(PathRule {
                                                allow: true,
                                                ..PathRule::default()
                                            });
                                        });
                                    }
                                >
                                    <Icon name=IconName::Plus />
                                    <span>{move || tt(context, "Add rule")}</span>
                                </button>
                            </div>
                        </div>
                    </div>
                    <div class="af-fx-savebar">
                        <span class="af-fx-savebar-meta">
                            <Show when=move || form.dirty()>
                                <span
                                    class="af-v2-dot"
                                    data-tone="warn"
                                    aria-hidden="true"
                                ></span>
                                <span>{move || tt(context, "Common.unsavedChanges")}</span>
                            </Show>
                        </span>
                        <div class="af-fx-savebar-acts">
                            <button
                                type="button"
                                class="af-v2-btn"
                                data-variant="ghost"
                                disabled=move || {
                                    form.busy.get() || !form.dirty() || !can_write_policy.get()
                                }
                                on:click=move |_| reset.set(true)
                            >
                                {move || tt(context, "Discard edits…")}
                            </button>
                            <button
                                type="button"
                                class="af-v2-btn-primary"
                                disabled=move || {
                                    form.busy.get() || !form.dirty() || !can_write_policy.get()
                                }
                                title=move || {
                                    context
                                        .areas_block_reason(&POLICY_WRITE_REQS)
                                        .unwrap_or_default()
                                }
                                on:click=move |_| form.save()
                            >
                                {move || tt(context, "Save policy")}
                            </button>
                        </div>
                    </div>
                </Show>
            </div>
            <ConfirmDialog
                open=switch
                title="Switch target user?"
                message="Unsaved policy changes for the current user will be discarded."
                on_confirm=Callback::new(move |()| {
                    switch.set(false);
                    form.load();
                })
            />
            <ConfirmDialog
                open=reset
                title="Discard policy edits?"
                message="Restore the last loaded policy."
                on_confirm=Callback::new(move |()| {
                    form.draft
                        .update(|draft| {
                            if let Some(draft) = draft {
                                draft.reset();
                            }
                        });
                    reset.set(false);
                })
            />
        </section>
    }
}

#[cfg(test)]
mod draft_tests {
    use super::*;
    use serde_json::json;

    fn policy(document: Value) -> FormDraft<PolicyDocument> {
        FormDraft::new(serde_json::from_value(document).unwrap())
    }

    #[test]
    fn edits_are_recorded_per_field_and_sent_in_the_format_the_server_reads() {
        let mut draft = policy(json!({
            "permissions": {"read": true, "share": true},
            "rules": [],
            "scope": "",
            "from_a_newer_release": {"kept": true},
        }));
        record_change(&mut draft, |policy| policy.scope = "media".into()).unwrap();
        record_change(&mut draft, |policy| policy.permissions.share = Some(false)).unwrap();
        record_change(&mut draft, |policy| {
            policy.rules.push(PathRule {
                allow: true,
                ..PathRule::default()
            });
            set_rule_regex(&mut policy.rules[0], true);
        })
        .unwrap();
        assert_eq!(
            draft.dirty_fields().collect::<Vec<_>>(),
            ["/permissions/share", "/rules", "/scope"]
        );
        assert_eq!(
            json_body(&draft.value().unwrap()),
            json!({
                "permissions": {"read": true, "share": false},
                "rules": [{"path": "", "allow": true, "regex": true, "regexp": {"raw": ".*"}}],
                "scope": "media",
                "from_a_newer_release": {"kept": true},
            })
        );

        record_change(&mut draft, |policy| {
            set_rule_regex(&mut policy.rules[0], false)
        })
        .unwrap();
        assert_eq!(
            json_body(&draft.value().unwrap())["rules"],
            json!([{"path": "", "allow": true, "regex": false}])
        );

        // Undoing every edit leaves nothing to save.
        record_change(&mut draft, |policy| {
            policy.rules.clear();
            policy.scope.clear();
            policy.permissions.share = Some(true);
        })
        .unwrap();
        assert!(!draft.is_dirty());
    }

    #[test]
    fn a_permission_the_server_did_not_record_can_be_set() {
        let mut draft = policy(json!({"permissions": {"read": true}}));
        record_change(&mut draft, |policy| policy.permissions.execute = Some(true)).unwrap();
        record_change(&mut draft, |policy| policy.permissions.read = Some(false)).unwrap();
        record_change(&mut draft, |policy| {
            policy.permissions.execute = Some(false)
        })
        .unwrap();
        let permissions = draft.value().unwrap().permissions;
        assert_eq!(permissions.read, Some(false));
        assert_eq!(permissions.execute, Some(false));
    }
}
