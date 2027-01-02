use crate::state::{
    app, poll_while_visible, poll_while_visible_or, run_resource_read, use_api_typed_when,
    use_api_when, ApiResource, PeerArea, ResourceReads, TabId,
};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{ConfirmDialog, DataGrid, Modal, Section, TabPanel};
use crate::tabs::notifications::NotificationsSettings;
use crate::tabs::GrantInvalidationBoundary;
use af_web_core::{
    api::{json_body, storage_get, storage_set, ApiClient, ApiError},
    draft::FormDraft,
    models::api_settings::{SettingsResponse, SettingsSaveResponse},
};
use af_web_ui::{tab_dom_id, GridColumn, Icon, IconName, QrCodeSvg};
use futures::future::{select, Either};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::future::Future;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};

pub use af_web_shared::forms::*;
mod general;
use general::*;
mod appearance;
use appearance::*;
mod updates;
use updates::*;
mod providers;
use providers::*;
mod security;
use security::*;
mod backups_oidc;
use backups_oidc::*;
mod oidc;
use oidc::*;
mod metadata;
use metadata::*;

const LANGUAGES: [(&str, &str); 6] = [
    ("en", "English"),
    ("de", "Deutsch"),
    ("dk", "Dansk"),
    ("es", "Español"),
    ("fr", "Français"),
    ("zh", "中文"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubtabGroup {
    Server,
    You,
}

impl SubtabGroup {
    const ALL: [Self; 2] = [Self::Server, Self::You];

    fn label_key(self) -> &'static str {
        match self {
            Self::Server => "SettingsUi.navGroup.server",
            Self::You => "SettingsUi.navGroup.you",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SubtabSpec {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    icon: IconName,
    group: SubtabGroup,
    admin_only: bool,
}

/// The Settings subtabs in grouped display order: the id (the deep-link contract of
/// `navigate_to_subtab`), the label key, pane description key, nav icon, group and
/// whether only administrators see it.
const SUBTABS: [SubtabSpec; 9] = [
    SubtabSpec {
        id: "general",
        label: "Settings.general",
        description: "SettingsUi.paneDesc.general",
        icon: IconName::SlidersHorizontal,
        group: SubtabGroup::Server,
        admin_only: false,
    },
    SubtabSpec {
        id: "providers",
        label: "FlowAI",
        description: "SettingsUi.paneDesc.providers",
        icon: IconName::Sparkles,
        group: SubtabGroup::Server,
        admin_only: false,
    },
    SubtabSpec {
        id: "notifications",
        label: "Navigation.notifications",
        description: "SettingsUi.paneDesc.notifications",
        icon: IconName::Bell,
        group: SubtabGroup::Server,
        admin_only: false,
    },
    SubtabSpec {
        id: "updates",
        label: "SettingsUpdates.tab",
        description: "SettingsUi.paneDesc.updates",
        icon: IconName::Download,
        group: SubtabGroup::Server,
        admin_only: true,
    },
    SubtabSpec {
        id: "backups",
        label: "Settings.backupsRestore",
        description: "SettingsUi.paneDesc.backups",
        icon: IconName::Archive,
        group: SubtabGroup::Server,
        admin_only: true,
    },
    SubtabSpec {
        id: "oidc",
        label: "Settings.singleSignOn",
        description: "SettingsOidc.intro",
        icon: IconName::KeyRound,
        group: SubtabGroup::Server,
        admin_only: true,
    },
    SubtabSpec {
        id: "metadata",
        label: "Settings.metadata",
        description: "SettingsUi.paneDesc.metadata",
        icon: IconName::Tag,
        group: SubtabGroup::Server,
        admin_only: true,
    },
    SubtabSpec {
        id: "appearance",
        label: "SettingsAppearance.tab",
        description: "Settings.deviceImmediate",
        icon: IconName::Palette,
        group: SubtabGroup::You,
        admin_only: false,
    },
    SubtabSpec {
        id: "profile",
        label: "Settings.security2fa",
        description: "SettingsUi.paneDesc.profile",
        icon: IconName::ShieldCheck,
        group: SubtabGroup::You,
        admin_only: false,
    },
];

fn visible_subtabs(is_admin: bool) -> impl Iterator<Item = (&'static str, &'static str)> {
    SUBTABS
        .into_iter()
        .filter(move |spec| is_admin || !spec.admin_only)
        .map(|spec| (spec.id, spec.label))
}

fn subtab_spec(id: &str) -> SubtabSpec {
    SUBTABS
        .into_iter()
        .find(|spec| spec.id == id)
        .unwrap_or(SUBTABS[0])
}

/// Whether `subtab` shows data held under the settings grant, so a viewer without it
/// is told why the pane is empty. The "You" subtabs are about this server and this
/// device and never need that notice.
fn needs_settings_grant_notice(subtab: &str, can_read: bool) -> bool {
    !can_read && subtab_spec(subtab).group == SubtabGroup::Server
}

fn next_nav_index(current: usize, len: usize, key: &str) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match key {
        "ArrowDown" | "ArrowRight" => Some((current + 1) % len),
        "ArrowUp" | "ArrowLeft" => Some((current + len - 1) % len),
        "Home" => Some(0),
        "End" => Some(len - 1),
        _ => None,
    }
}

fn default_subtab(is_admin: bool) -> &'static str {
    if is_admin {
        "general"
    } else {
        "appearance"
    }
}

/// The subtab to show for `requested`; unknown and hidden ids fall back to the
/// viewer's default.
fn resolve_subtab(requested: &str, is_admin: bool) -> &'static str {
    visible_subtabs(is_admin)
        .map(|(id, _)| id)
        .find(|id| *id == requested)
        .unwrap_or_else(|| default_subtab(is_admin))
}

/// A deep link as `(subtab, provider to focus)`. `providers/<id>` opens the
/// FlowAI subtab on that provider.
fn route_subtab(target: &str, is_admin: bool) -> (&'static str, Option<&'static str>) {
    match target.strip_prefix("providers/") {
        Some(provider) => (
            resolve_subtab("providers", is_admin),
            crate::tabs::ai_chat::PROVIDERS
                .iter()
                .find(|(id, _, _)| *id == provider)
                .map(|(id, _, _)| *id),
        ),
        None => (resolve_subtab(target, is_admin), None),
    }
}

const API_KEYS: [&str; 3] = ["geminiApiKey", "openaiApiKey", "anthropicApiKey"];

/// Server-provided credentials are only ever presented as configured.
fn mask_api_keys(settings: &mut Value) {
    for key in API_KEYS {
        if !text(settings, key).is_empty() {
            settings[key] = json!("****");
        }
    }
}

/// What the server said about its settings, for the rest of the dashboard: no
/// default stands in for a setting it did not send.
fn settings_snapshot(server: &SettingsResponse) -> Value {
    let mut snapshot = json_body(server);
    mask_api_keys(&mut snapshot);
    snapshot
}

/// What the form shows: the server's settings, with a default for each one it
/// did not send. Only [`save_changed_fields`] decides what is saved, so a
/// default shown here never reaches the server.
fn settings_value(server: Value) -> Value {
    let mut value = json!({
        "aiModel":"", "localProvider":"", "localModel":"", "systemPrompt":"",
        "language":"en", "timezone":"UTC", "updateChannel":"stable", "defaultDashboard":"overview",
        "setupCompleted":false, "baseDomain":"", "geminiApiKey":"", "openaiApiKey":"",
        "lmStudioEndpoint":"", "ollamaEndpoint":"", "anthropicApiKey":"", "anthropicEndpoint":"",
        "aiProvider":"", "claudeCliEnabled":false, "codexCliEnabled":false,
        "geminiAcpEnabled":false, "geminiAcpAgent":"gemini"
    });
    if let Some(fields) = server.as_object() {
        for (key, field) in fields {
            value[key] = field.clone();
        }
    }
    mask_api_keys(&mut value);
    value
}

fn apply_changed_fields(mut payload: Value, fields: &[String], submitted: &Value) -> Value {
    for field in fields {
        let Some(value) = submitted.pointer(field) else {
            continue;
        };
        match payload.pointer_mut(field) {
            Some(target) => *target = value.clone(),
            // The server did not send this setting; the edit still counts.
            None => payload[field.trim_start_matches('/')] = value.clone(),
        }
    }
    payload
}

fn partial_settings_payload(
    server: &SettingsResponse,
    fields: &[String],
    submitted: &Value,
) -> Value {
    let mut payload = serde_json::Map::new();
    if let Some(revision) = server.settings.revision {
        payload.insert("revision".to_owned(), json!(revision));
    }
    apply_changed_fields(Value::Object(payload), fields, submitted)
}

/// Applies this device's changed fields over a fresh server read and writes the
/// result. Only the edited fields (plus the read's `revision`) are sent so
/// untouched settings like `baseDomain` cannot trigger unrelated server-side
/// side effects or fail on unrelated stored state. If an older (`<= v4.1.0`)
/// server rejects the partial body with HTTP 422, this falls back once to
/// sending the full read snapshot with the edited fields applied.
///
/// The payload carries that read's `revision`, so if another save lands in
/// between, the server refuses the write; then this reads again, reapplies the
/// same fields and tries once more.
///
/// A setting the server did not send is left out of the write, never replaced
/// by a default, and a read that does not decode stops the save.
async fn save_changed_fields<Reading, Writing>(
    fields: &[String],
    submitted: &Value,
    mut read: impl FnMut() -> Reading,
    mut write: impl FnMut(Value) -> Writing,
) -> Result<(), ApiError>
where
    Reading: Future<Output = Result<SettingsResponse, ApiError>>,
    Writing: Future<Output = Result<SettingsSaveResponse, ApiError>>,
{
    let mut retried_conflict = false;
    let mut send_full = false;
    loop {
        let server = read().await?;
        let partial = partial_settings_payload(&server, fields, submitted);
        let full =
            apply_changed_fields(settings_snapshot(&server.into_update()), fields, submitted);
        let payload = if send_full { full.clone() } else { partial };
        let mut result = write(payload.clone()).await;
        if !send_full && payload != full && result.as_ref().is_err_and(|error| error.status == 422)
        {
            // Servers up to v4.1.0 require every setting, so fall back to what was read.
            send_full = true;
            result = write(full).await;
        }
        match result {
            Err(error) if !retried_conflict && is_save_conflict(&error) => {
                retried_conflict = true;
            }
            result => return result.map(|_| ()),
        }
    }
}

async fn read_settings() -> Result<SettingsResponse, ApiError> {
    ApiClient.get_typed("/api/v1/auth/settings").await
}

fn is_save_conflict(error: &ApiError) -> bool {
    error.code.as_deref() == Some("SETTINGS_CHANGED")
}

fn use_settings_resource(can_read: Signal<bool>) -> ApiResource<Option<SettingsResponse>> {
    let context = app();
    let resource = ApiResource {
        data: RwSignal::new(None),
        loading: RwSignal::new(false),
        error: RwSignal::new(None),
        revision: RwSignal::new(0),
    };
    let generation = RwSignal::new(0u64);
    let reads = StoredValue::new_local(ResourceReads::default());
    on_cleanup(move || reads.update_value(|reads| reads.cancel()));
    Effect::new(move |_| {
        let epoch = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        let allowed = can_read.get();
        let grant_epoch = context.area_revocation_epoch(PeerArea::Settings);
        let revision = resource.revision.get();
        generation.update(|value| *value = value.wrapping_add(1));
        let ticket = generation.get_untracked();
        if !allowed {
            reads.update_value(|reads| reads.cancel());
            resource.data.set(None);
            resource.error.set(None);
            resource.loading.set(false);
            return;
        }
        let request = context.begin_settings_request();
        resource.loading.set(true);
        resource.error.set(None);
        let Some(job) = reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let work = async {
                if generation.try_get_untracked() != Some(ticket)
                    || resource.revision.try_get_untracked() != Some(revision)
                    || context.session_epoch.try_get_untracked() != Some(epoch)
                    || context.server_epoch.try_get_untracked() != Some(server_epoch)
                    || context.area_revocation_epoch_untracked(PeerArea::Settings) != grant_epoch
                    || !context.can_read_area_untracked(PeerArea::Settings)
                {
                    return None;
                }
                Some(read_settings().await)
            };
            let Some(Some(result)) = run_resource_read(job, work).await else {
                return;
            };
            if generation.try_get_untracked() != Some(ticket)
                || resource.revision.try_get_untracked() != Some(revision)
                || context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != grant_epoch
                || !context.can_read_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(server) => {
                    if context.finish_settings_request(request, settings_snapshot(&server)) {
                        resource.data.set(Some(server));
                    }
                    resource.error.set(None);
                }
                Err(error) => {
                    if !matches!(
                        error.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) {
                        resource.error.set(Some(error));
                    }
                }
            }
            resource.loading.set(false);
        });
    });
    resource
}

/// The width below which `input.css` lays the section tabs out as one
/// horizontal strip. Keep in step with that media query.
const NAV_STRIP_QUERY: &str = "(max-width: 1100px)";

/// Follows whether the section tabs are currently the horizontal strip.
fn use_nav_strip() -> Signal<bool> {
    let strip = RwSignal::new(false);
    if let Some(query) = crate::state::media_query(NAV_STRIP_QUERY) {
        let matches = |query: &wasm_bindgen::JsValue| {
            js_sys::Reflect::get(query, &"matches".into())
                .ok()
                .and_then(|value| value.as_bool())
                == Some(true)
        };
        strip.set(matches(&query));
        if let Ok(target) = query.clone().dyn_into::<web_sys::EventTarget>() {
            let listener = gloo_events::EventListener::new(&target, "change", move |_| {
                let _ = strip.try_set(matches(&query));
            });
            // Removed together with the component that owns it.
            StoredValue::new_local(listener);
        }
    }
    strip.into()
}

/// How much of the neighbouring tab stays visible beside the open one in the strip.
/// The strip's `scroll-padding-inline` in `input.css` is the same distance.
const NAV_STRIP_PEEK: f64 = 48.0;

/// How far the strip must scroll so a tab spanning `left..left + width` (measured
/// from the strip's own left edge) aligns cleanly at the left edge without leaving
/// a fragment of the preceding item, while keeping [`NAV_STRIP_PEEK`] on the right.
fn nav_strip_scroll_delta(left: f64, width: f64, strip_width: f64) -> f64 {
    let right_limit = (strip_width - NAV_STRIP_PEEK).max(0.0);
    if left < 0.0 {
        left
    } else if left + width > right_limit {
        // Never so far that the tab's own start leaves the strip.
        (left + width - right_limit).min(left)
    } else {
        0.0
    }
}

/// While the section tabs are a strip, keeps the open one in view. Only the strip
/// scrolls: `scrollIntoView` would also move the page and the Tab starting point.
fn keep_open_tab_in_strip(active: RwSignal<String>, strip: Signal<bool>, is_admin: Signal<bool>) {
    Effect::new(move |_| {
        is_admin.track();
        let id = tab_dom_id("settings", "tab", &active.get());
        if !strip.get() {
            return;
        }
        // After layout: on first paint the tabs are not measured yet.
        request_animation_frame(move || {
            let Some(tab) = web_sys::window()
                .and_then(|window| window.document())
                .and_then(|document| document.get_element_by_id(&id))
            else {
                return;
            };
            let Some(nav) = tab.parent_element() else {
                return;
            };
            let bounds = nav.get_bounding_client_rect();
            let item = tab.get_bounding_client_rect();
            let delta =
                nav_strip_scroll_delta(item.left() - bounds.left(), item.width(), bounds.width());
            if delta != 0.0 {
                nav.set_scroll_left(nav.scroll_left() + delta.round() as i32);
            }
        });
    });
}

#[component]
fn SettingsNav(active: RwSignal<String>, is_admin: Signal<bool>) -> impl IntoView {
    let context = app();
    let strip = use_nav_strip();
    keep_open_tab_in_strip(active, strip, is_admin);
    let on_keydown = move |event: web_sys::KeyboardEvent| {
        let admin = is_admin.get_untracked();
        let keys: Vec<&'static str> = visible_subtabs(admin).map(|(id, _)| id).collect();
        let current = keys
            .iter()
            .position(|key| *key == active.get_untracked())
            .unwrap_or(0);
        let Some(next) = next_nav_index(current, keys.len(), &event.key()) else {
            return;
        };
        event.prevent_default();
        let next_id = keys[next];
        active.set(next_id.to_string());
        let dom_id = tab_dom_id("settings", "tab", next_id);
        if let Some(element) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id(&dom_id))
        {
            if let Some(element) = element.dyn_ref::<web_sys::HtmlElement>() {
                let _ = element.focus();
            }
        }
    };
    view! {
        <nav
            class="af-set-nav"
            role="tablist"
            aria-orientation=move || if strip.get() { "horizontal" } else { "vertical" }
            aria-label=move || tt(context, "SettingsUi.sectionsNav")
            on:keydown=on_keydown
        >
            {move || {
                let admin = is_admin.get();
                SubtabGroup::ALL
                    .into_iter()
                    .filter_map(move |group| {
                        let items: Vec<SubtabSpec> = SUBTABS
                            .into_iter()
                            .filter(|spec| spec.group == group && (admin || !spec.admin_only))
                            .collect();
                        if items.is_empty() {
                            return None;
                        }
                        let caption = view! {
                            <div
                                class="af-set-nav-cap"
                                role="presentation"
                                aria-hidden="true"
                            >
                                {move || tt(context, group.label_key())}
                            </div>
                        };
                        let buttons = items
                            .into_iter()
                            .map(|spec| {
                                let tab_id = tab_dom_id("settings", "tab", spec.id);
                                let panel_id = tab_dom_id("settings", "tabpanel", spec.id);
                                view! {
                                    <button
                                        type="button"
                                        role="tab"
                                        class="af-set-nav-item"
                                        id=tab_id
                                        aria-selected=move || {
                                            if active.with(|a| a == spec.id) {
                                                "true"
                                            } else {
                                                "false"
                                            }
                                        }
                                        // Only the open panel exists in the DOM.
                                        aria-controls=move || {
                                            active
                                                .with(|a| a == spec.id)
                                                .then(|| panel_id.clone())
                                        }
                                        tabindex=move || {
                                            if active.with(|a| a == spec.id) { 0 } else { -1 }
                                        }
                                        on:click=move |_| active.set(spec.id.to_string())
                                    >
                                        <Icon name=spec.icon />
                                        <span>{move || tt(context, spec.label)}</span>
                                    </button>
                                }
                            })
                            .collect_view();
                        Some(view! { {caption} {buttons} })
                    })
                    .collect_view()
            }}
        </nav>
    }
}

#[component]
pub fn SettingsTab() -> impl IntoView {
    // Shared form widgets drop their v1 utility classes under this page.
    provide_context(SettingsV2);
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let settings = use_settings_resource(can_read_settings);
    poll_resource_when(settings, 30_000, move || {
        context.can_read_area_untracked(PeerArea::Settings)
    });
    let draft = RwSignal::new(FormDraft::new(settings_value(
        if can_read_settings.get_untracked() {
            context.settings.get_untracked()
        } else {
            Value::Null
        },
    )));
    let busy = RwSignal::new(false);
    let save_ticket = RwSignal::new(0u64);
    let active = RwSignal::new(default_subtab(context.is_admin_untracked()).to_string());
    let focus_provider = RwSignal::new(None::<&'static str>);
    let open_subtab = move |target: String| {
        let (subtab, provider) = route_subtab(&target, context.is_admin_untracked());
        focus_provider.set(provider);
        active.set(subtab.into());
    };
    if let Some(target) = context.take_pending_subtab(TabId::Settings) {
        open_subtab(target);
    }
    Effect::new(move |_| {
        context.pending_subtab.track();
        if let Some(target) = context.take_pending_subtab(TabId::Settings) {
            open_subtab(target);
        }
    });
    // A role change can hide the open subtab.
    Effect::new(move |_| {
        let admin = context.is_admin();
        let current = active.get_untracked();
        let allowed = resolve_subtab(&current, admin);
        if current != allowed {
            active.set(allowed.into());
        }
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        let allowed = can_read_settings.get();
        save_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        draft.set(FormDraft::new(settings_value(if allowed {
            context.settings.get_untracked()
        } else {
            Value::Null
        })));
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Settings) {
            save_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
        }
    });
    Effect::new(move |_| {
        if !can_read_settings.get() {
            return;
        }
        let server = settings
            .data
            .with(|server| server.as_ref().map(settings_snapshot));
        if let Some(server) = server {
            draft.update(|draft| draft.apply_server_refresh(settings_value(server)));
        }
    });
    let save = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area(PeerArea::Settings)
        {
            return;
        }
        let sent = draft_value(draft);
        let fields =
            draft.with_untracked(|d| d.dirty_fields().map(str::to_string).collect::<Vec<_>>());
        if fields.iter().any(|field| field == "/aiModel")
            && !crate::tabs::ai_chat::valid_model(&text(&sent, "aiModel"))
        {
            context.toast(tt(context, "Enter a model identifier"), true);
            return;
        }
        // Every subtab saves the shared draft, so the FlowAI pairing check runs here too.
        if blocks_save(&sent, fields.iter().map(String::as_str)) {
            context.toast(tt(context, "FlowAISettings.fixModel"), true);
            return;
        }
        if fields.iter().any(|field| field == "/timezone")
            && !valid_time_zone(&text(&sent, "timezone"))
        {
            context.toast(tt(context, "Settings.timezoneInvalid"), true);
            return;
        }
        // The server stores the normalized domain; `sent` stays as typed so
        // newer edits are still detected when the save is acknowledged.
        let mut submitted = sent.clone();
        if fields.iter().any(|field| field == "/baseDomain") {
            let Some(domain) = normalize_base_domain(&text(&sent, "baseDomain")) else {
                context.toast(
                    tt(
                        context,
                        "Enter a base domain without a scheme, port or path",
                    ),
                    true,
                );
                return;
            };
            submitted["baseDomain"] = json!(domain);
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        save_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = save_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, save_ticket, ticket);
        spawn_local(async move {
            let result = async {
                save_changed_fields(
                    &fields,
                    &submitted,
                    || async move {
                        let server = read_settings().await?;
                        if save_ticket.try_get_untracked() != Some(ticket)
                            || context.session_epoch.try_get_untracked() != Some(session_epoch)
                            || context.server_epoch.try_get_untracked() != Some(server_epoch)
                            || context.area_revocation_epoch_untracked(PeerArea::Settings)
                                != settings_grant
                            || !context.is_admin_untracked()
                            || !context.can_write_area_untracked(PeerArea::Settings)
                        {
                            return Err(ApiError {
                                status: 0,
                                code: Some("SERVER_CHANGED".into()),
                                message: "Server changed; request cancelled".into(),
                            });
                        }
                        Ok(server)
                    },
                    |payload| async move {
                        ApiClient
                            .put_typed("/api/v1/admin/settings", Some(&payload))
                            .await
                    },
                )
                .await?;
                read_settings().await
            }
            .await;
            if draft.try_get_untracked().is_none()
                || save_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.is_admin_untracked()
                || !context.can_read_area_untracked(PeerArea::Settings)
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(server) => {
                    let snapshot = settings_snapshot(&server);
                    draft.update(|draft| {
                        let _ = draft.acknowledge_saved(&sent, settings_value(snapshot.clone()));
                    });
                    context.publish_settings_save(snapshot);
                    settings.commit(Some(server));
                    context.toast(tt(context, "Settings saved"), false);
                }
                Err(error) if is_save_conflict(&error) => {
                    // The draft keeps the edits; show them over the newest values.
                    settings.refresh();
                    context.toast(tt(context, "Settings.saveConflict"), true);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    let ready = Signal::derive(move || {
        can_read_settings.get()
            && (settings.data.with(Option::is_some) || context.settings.with(Value::is_object))
    });
    // One subtab is mounted at a time; admin-only ones also require the role.
    let shows = move |subtab: &'static str| active.with(|active| active == subtab);
    let active_spec = Signal::derive(move || subtab_spec(&active.get()));
    view! {
        <section class="af-page af-settings" data-ui="v2">
            <header class="af-page-intro">
                <div class="min-w-0">
                    <h2 class="af-page-title">{move || tt(context, "Settings.title")}</h2>
                    <p class="af-page-lede">{move || tt(context, "Settings.lede")}</p>
                </div>
            </header>
            <div class="af-set-layout">
                <SettingsNav
                    active
                    is_admin=Signal::derive(move || context.is_admin())
                />
                <TabPanel id_prefix="settings" id=Signal::derive(move || active.get())>
                    <div class="af-set-pane">
                        <header class="af-set-pane-head">
                            <h3 class="af-set-pane-title">
                                {move || tt(context, active_spec.get().label)}
                            </h3>
                            <p class="af-set-pane-desc">
                                {move || tt(context, active_spec.get().description)}
                            </p>
                        </header>
                        <Show when=move || {
                            active
                                .with(|active| {
                                    needs_settings_grant_notice(active, can_read_settings.get())
                                })
                        }>
                            <SettingsCallout tone="accent" role="status">
                                {move || {
                                    context
                                        .area_block_reason(PeerArea::Settings, false)
                                        .unwrap_or_default()
                                }}
                            </SettingsCallout>
                        </Show>
                        <ResourceFeedback resource=settings />
                        <Show when=move || shows("general")>
                            <GeneralSettings draft busy on_save=save ready />
                        </Show>
                        <Show when=move || shows("appearance")>
                            <AppearanceSettings />
                        </Show>
                        // Members get the read-only summary inside `ProviderSettings`.
                        <Show when=move || shows("providers") && can_read_settings.get()>
                            <ProviderSettings draft busy on_save=save focus_provider />
                        </Show>
                        <Show when=move || shows("providers") && !can_read_settings.get() && !context.is_admin()>
                            <SettingsGroup title="FlowAISettings.availableToYou" panel=false>
                                <SettingsCallout tone="accent" role="status">
                                    <div class="af-set-callout-body">
                                        <p>{move || tt(context, crate::tabs::ai_chat::member_chat_help(&json_body(&settings.data.get())))}</p>
                                        <button
                                            type="button"
                                            class="af-btn af-v2-btn--sm"
                                            on:click=move |_| context.select_tab(TabId::AiChat)
                                        >
                                            {move || tt(context, "FlowAI")}
                                        </button>
                                    </div>
                                </SettingsCallout>
                            </SettingsGroup>
                        </Show>
                        <Show when=move || shows("notifications")>
                            <NotificationsSettings />
                        </Show>
                        <Show when=move || shows("updates") && context.is_admin()>
                            <GrantInvalidationBoundary areas=&[PeerArea::Updates]>
                                <SystemUpdates draft settings_busy=busy on_save=save />
                            </GrantInvalidationBoundary>
                        </Show>
                        <Show when=move || shows("profile")>
                            <ProfileSecurity />
                        </Show>
                        <Show when=move || shows("backups") && context.is_admin()>
                            <GrantInvalidationBoundary areas=&[PeerArea::Settings]>
                                <BackupsSettings />
                            </GrantInvalidationBoundary>
                        </Show>
                        <Show when=move || shows("oidc") && context.is_admin()>
                            <GrantInvalidationBoundary areas=&[PeerArea::Settings]>
                                <OidcSettings />
                            </GrantInvalidationBoundary>
                        </Show>
                        <Show when=move || shows("metadata") && context.is_admin()>
                            <GrantInvalidationBoundary areas=&[PeerArea::Settings]>
                                <MetadataSettings />
                            </GrantInvalidationBoundary>
                        </Show>
                    </div>
                </TabPanel>
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_read(body: Value) -> SettingsResponse {
        serde_json::from_value(body).unwrap()
    }

    /// The body written when `fields` of `submitted` are saved over `read`.
    fn saved_body(fields: &[&str], submitted: Value, read: Value) -> Value {
        let fields: Vec<String> = fields.iter().map(|field| field.to_string()).collect();
        let mut written = Value::Null;
        futures::executor::block_on(save_changed_fields(
            &fields,
            &submitted,
            || std::future::ready(Ok(server_read(read.clone()))),
            |payload| {
                written = payload;
                std::future::ready(Ok(SettingsSaveResponse::default()))
            },
        ))
        .unwrap();
        written
    }

    #[test]
    fn a_save_sends_only_changed_fields_and_revision_without_echoing_untouched_settings() {
        // An older server without a revision, a time zone or a base domain.
        let form = settings_value(json!({"language": "en"}));
        assert_eq!(form["timezone"], "UTC");
        assert_eq!(
            saved_body(&["/language"], form, json!({"language": "de"})),
            json!({"language": "en"})
        );
        // Only the edited field and the read's revision are sent; untouched
        // fields like baseDomain are omitted so they cannot trigger side effects.
        assert_eq!(
            saved_body(
                &["/timezone"],
                json!({"language": "en", "timezone": "America/New_York", "baseDomain": "home.example.test"}),
                json!({"language": "de", "baseDomain": "home.example.test", "revision": 4}),
            ),
            json!({"timezone": "America/New_York", "revision": 4})
        );
    }

    #[test]
    fn a_legacy_422_falls_back_to_returning_unedited_settings_as_they_were_read() {
        let save_with_legacy_fallback = |fields: &[&str], submitted: Value, read: Value| {
            let fields: Vec<String> = fields.iter().map(|field| field.to_string()).collect();
            let mut writes = Vec::new();
            futures::executor::block_on(save_changed_fields(
                &fields,
                &submitted,
                || std::future::ready(Ok(server_read(read.clone()))),
                |payload| {
                    writes.push(payload);
                    if writes.len() == 1 {
                        std::future::ready(Err(ApiError {
                            status: 422,
                            code: None,
                            message: "missing field `aiModel`".into(),
                        }))
                    } else {
                        std::future::ready(Ok(SettingsSaveResponse::default()))
                    }
                },
            ))
            .unwrap();
            writes
        };

        let read = json!({
            "language": "de", "localModel": "", "baseDomain": "home.example.test",
            "geminiApiKey": "****1234", "openaiApiKey": "", "ollamaEndpoint": "http://ollama:11434",
            "configuredAiProviders": ["ollama"], "futureOption": {"enabled": true}, "revision": 9,
        });
        let writes = save_with_legacy_fallback(&["/language"], json!({"language": "fr"}), read);
        assert_eq!(writes[0], json!({"language": "fr", "revision": 9}));
        assert_eq!(
            writes[1],
            json!({
                "language": "fr", "localModel": "", "baseDomain": "home.example.test",
                "geminiApiKey": "****", "openaiApiKey": "",
                "ollamaEndpoint": "http://ollama:11434", "futureOption": {"enabled": true},
                "revision": 9,
            })
        );
        // Blanks that only mean "withheld" are not written back even on fallback.
        let writes = save_with_legacy_fallback(
            &["/language"],
            json!({"language": "fr"}),
            json!({
                "language": "de", "timezone": "UTC", "geminiApiKey": "", "openaiApiKey": "",
                "anthropicApiKey": "", "lmStudioEndpoint": "", "ollamaEndpoint": "",
                "anthropicEndpoint": "", "permittedAiProviders": ["ollama"],
            }),
        );
        assert_eq!(
            writes,
            vec![
                json!({"language": "fr"}),
                json!({"language": "fr", "timezone": "UTC"}),
            ]
        );
    }

    #[test]
    fn a_settings_read_that_does_not_decode_stops_the_save() {
        for body in ["null", "[1]", r#"{"language": 5}"#, r#"{"revision": "9"}"#] {
            let mut writes = 0;
            let result = futures::executor::block_on(save_changed_fields(
                &["/language".into()],
                &json!({"language": "fr"}),
                || {
                    std::future::ready(serde_json::from_str(body).map_err(|error| ApiError {
                        status: 200,
                        code: None,
                        message: error.to_string(),
                    }))
                },
                |_| {
                    writes += 1;
                    std::future::ready(Ok(SettingsSaveResponse::default()))
                },
            ));
            assert!(result.is_err(), "{body}");
            assert_eq!(writes, 0, "{body}");
        }
    }

    #[test]
    fn the_dashboard_is_not_told_defaults_the_server_did_not_send() {
        assert_eq!(
            settings_snapshot(&server_read(
                json!({"language": "de", "openaiApiKey": "sk-plaintext"})
            )),
            json!({"language": "de", "openaiApiKey": "****"})
        );
    }

    /// Runs a save against a server that refuses the first `conflicts` writes,
    /// with another administrator changing the timezone before each re-read.
    fn save_against(conflicts: usize) -> (Result<(), ApiError>, usize, Vec<Value>) {
        let mut reads = 0;
        let mut writes = Vec::new();
        let result = futures::executor::block_on(save_changed_fields(
            &["/language".into()],
            &json!({"language":"fr","timezone":"stale"}),
            || {
                reads += 1;
                std::future::ready(Ok(server_read(
                    json!({"language":"en","timezone":format!("zone-{reads}"),"revision":reads}),
                )))
            },
            |payload| {
                writes.push(payload);
                std::future::ready(if writes.len() <= conflicts {
                    Err(ApiError {
                        status: 409,
                        code: Some("SETTINGS_CHANGED".into()),
                        message: "changed".into(),
                    })
                } else {
                    Ok(SettingsSaveResponse::default())
                })
            },
        ));
        (result, reads, writes)
    }

    #[test]
    fn a_conflicting_save_rereads_and_reapplies_the_changed_fields_once() {
        for (conflicts, attempts) in [(0, 1), (1, 2), (2, 2), (3, 2)] {
            let (result, reads, writes) = save_against(conflicts);
            assert_eq!((reads, writes.len()), (attempts, attempts), "{conflicts}");
            assert_eq!(result.is_ok(), conflicts < 2, "{conflicts}");
            if let Err(error) = result {
                assert!(is_save_conflict(&error));
            }
            for (index, payload) in writes.iter().enumerate() {
                assert_eq!(payload["language"], "fr");
                assert!(payload.get("timezone").is_none());
                assert_eq!(payload["revision"], index + 1);
            }
        }
    }

    #[test]
    fn settings_refresh_masks_credentials_and_preserves_extra_fields() {
        let value = settings_value(
            json!({"language":"de","geminiApiKey":"secret-gemini","openaiApiKey":"enc:v1:opaque","anthropicApiKey":"secret-claude","futureOption":{"enabled":true}}),
        );
        for field in ["geminiApiKey", "openaiApiKey", "anthropicApiKey"] {
            assert_eq!(value[field], "****");
        }
        assert_eq!(value["language"], "de");
        assert_eq!(value["futureOption"]["enabled"], true);
        assert_eq!(value["updateChannel"], "stable");
        assert_eq!(settings_value(Value::Null)["geminiApiKey"], "");
    }

    #[test]
    fn unknown_and_hidden_deep_links_fall_back_by_role() {
        for id in ["updates", "backups", "oidc", "metadata"] {
            assert_eq!(resolve_subtab(id, true), id);
            assert_eq!(resolve_subtab(id, false), "appearance");
        }
        assert_eq!(resolve_subtab("nowhere", true), "general");
        assert_eq!(resolve_subtab("nowhere", false), "appearance");
        assert_eq!(resolve_subtab("general", false), "general");
        assert_eq!(resolve_subtab("notifications", false), "notifications");
    }
}
