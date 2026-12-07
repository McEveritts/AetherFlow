use crate::state::{
    app, json_rows, run_resource_read, use_api_when, ApiResource, PeerArea, ResourceReads, TabId,
};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{ConfirmDialog, DataGrid, Modal, Section, TabPanel};
use crate::tabs::notifications::NotificationsSettings;
use crate::tabs::GrantInvalidationBoundary;
use af_web_core::{
    api::{storage_get, storage_set, ApiClient, ApiError},
    draft::FormDraft,
    models::SelfUpdateJobStatus,
};
use af_web_ui::{tab_dom_id, GridColumn, Icon, IconName, QrCodeSvg};
use futures::future::{select, Either};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::future::Future;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};

mod forms;
pub use forms::*;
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
    for key in ["geminiApiKey", "openaiApiKey", "anthropicApiKey"] {
        let stored = text(&value, key);
        if !stored.is_empty() {
            // Server-provided credentials are only ever presented as configured.
            value[key] = json!("****");
        }
    }
    value
}

/// Applies this device's changed fields to a fresh server read and writes the
/// result. The payload carries that read's `revision`, so if another save lands
/// in between, the server refuses the write; then this reads again, reapplies
/// the same fields and tries once more.
async fn save_changed_fields<Reading, Writing>(
    fields: &[String],
    submitted: &Value,
    mut read: impl FnMut() -> Reading,
    mut write: impl FnMut(Value) -> Writing,
) -> Result<(), ApiError>
where
    Reading: Future<Output = Result<Value, ApiError>>,
    Writing: Future<Output = Result<Value, ApiError>>,
{
    let mut retried = false;
    loop {
        // The backend accepts the complete schema, so everything this device did
        // not change comes from the server.
        let mut payload = settings_value(read().await?);
        for field in fields {
            if let (Some(target), Some(value)) =
                (payload.pointer_mut(field), submitted.pointer(field))
            {
                *target = value.clone();
            }
        }
        match write(payload).await {
            Err(error) if !retried && is_save_conflict(&error) => retried = true,
            result => return result.map(|_| ()),
        }
    }
}

fn is_save_conflict(error: &ApiError) -> bool {
    error.code.as_deref() == Some("SETTINGS_CHANGED")
}

fn use_settings_resource(can_read: Signal<bool>) -> ApiResource {
    let context = app();
    let resource = ApiResource {
        data: RwSignal::new(Value::Null),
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
            resource.data.set(Value::Null);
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
                Some(ApiClient.get("/api/v1/auth/settings").await)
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
                Ok(value) => {
                    let normalized = settings_value(value);
                    if context.finish_settings_request(request, normalized.clone()) {
                        resource.data.set(normalized);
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
        let value = settings.data.get();
        if value.is_object() {
            let value = settings_value(value);
            draft.update(|draft| draft.apply_server_refresh(value));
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
                        let server = ApiClient.get("/api/v1/auth/settings").await?;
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
                            .put("/api/v1/admin/settings", Some(&payload))
                            .await
                    },
                )
                .await?;
                ApiClient.get("/api/v1/auth/settings").await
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
                    let server = settings_value(server);
                    draft.update(|draft| {
                        let _ = draft.acknowledge_saved(&sent, server.clone());
                    });
                    context.publish_settings_save(server.clone());
                    settings.commit(server);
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
            && (settings.data.with(Value::is_object) || context.settings.with(Value::is_object))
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
                                        <p>{move || tt(context, settings.data.with(crate::tabs::ai_chat::member_chat_help))}</p>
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
                let server =
                    json!({"language":"en","timezone":format!("zone-{reads}"),"revision":reads});
                std::future::ready(Ok(server))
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
                    Ok(Value::Null)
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
                assert_eq!(payload["timezone"], format!("zone-{}", index + 1));
                assert_eq!(payload["revision"], index + 1);
            }
        }
    }

    #[test]
    fn other_save_errors_are_not_retried() {
        let mut writes = 0;
        let result = futures::executor::block_on(save_changed_fields(
            &[],
            &Value::Null,
            || std::future::ready(Ok(json!({}))),
            |_| {
                writes += 1;
                std::future::ready(Err(ApiError {
                    status: 409,
                    code: Some("AI_PROVIDER_DISABLED".into()),
                    message: "disabled".into(),
                }))
            },
        ));
        assert!(result.is_err());
        assert_eq!(writes, 1);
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
    fn typed_update_receipts_normalize_without_overwriting_api_evidence() {
        let receipt = SelfUpdateJobStatus {
            status: "succeeded".into(),
            completed: true,
            success: true,
            job_unit: "aetherflow-self-update-deploy-stable-0123456789abcdef.service".into(),
            exit_code: Some(0),
            ..Default::default()
        };
        let mut value = serde_json::to_value(receipt).unwrap();
        value["phase"] = json!("verified");
        let normalized = update_status(&value);
        assert_eq!(normalized["state"], "complete");
        assert_eq!(normalized["operationId"], value["job_unit"]);
        assert_eq!(normalized["phase"], "verified");
        value["state"] = json!("interrupted");
        assert_eq!(update_status(&value)["state"], "interrupted");
        let legacy = json!({"state":"running","operationId":"legacy-job","extra":true});
        assert_eq!(update_status(&legacy), legacy);
    }

    #[test]
    fn subtabs_follow_the_documented_order_and_hide_admin_pages_from_members() {
        let ids = |admin| visible_subtabs(admin).map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(
            ids(true),
            [
                "general",
                "providers",
                "notifications",
                "updates",
                "backups",
                "oidc",
                "metadata",
                "appearance",
                "profile"
            ]
        );
        assert_eq!(
            ids(false),
            [
                "general",
                "providers",
                "notifications",
                "appearance",
                "profile"
            ]
        );
    }

    #[test]
    fn settings_nav_keyboard_navigation_wraps_and_supports_both_axes() {
        assert_eq!(next_nav_index(0, 5, "ArrowDown"), Some(1));
        assert_eq!(next_nav_index(0, 5, "ArrowRight"), Some(1));
        assert_eq!(next_nav_index(4, 5, "ArrowDown"), Some(0));
        assert_eq!(next_nav_index(0, 5, "ArrowUp"), Some(4));
        assert_eq!(next_nav_index(0, 5, "ArrowLeft"), Some(4));
        assert_eq!(next_nav_index(3, 5, "Home"), Some(0));
        assert_eq!(next_nav_index(1, 5, "End"), Some(4));
        assert_eq!(next_nav_index(1, 5, "Enter"), None);
        assert_eq!(next_nav_index(0, 0, "ArrowDown"), None);
    }

    #[test]
    fn settings_nav_ids_and_specs_match_subtab_contract() {
        assert_eq!(
            tab_dom_id("settings", "tab", "general"),
            "settings-tab-general"
        );
        assert_eq!(
            tab_dom_id("settings", "tabpanel", "oidc"),
            "settings-tabpanel-oidc"
        );
        assert_eq!(subtab_spec("appearance").group, SubtabGroup::You);
        assert_eq!(subtab_spec("profile").group, SubtabGroup::You);
        assert_eq!(subtab_spec("general").group, SubtabGroup::Server);
        assert_eq!(subtab_spec("unknown").id, "general");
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

    #[test]
    fn the_nav_strip_scrolls_cleanly_without_leaving_a_left_fragment() {
        // Comfortably inside: stay put.
        assert_eq!(nav_strip_scroll_delta(120.0, 100.0, 358.0), 0.0);
        assert_eq!(nav_strip_scroll_delta(0.0, 100.0, 358.0), 0.0);
        // Cut off or flush on the right keeps a right peek; clipped on the left aligns flush at 0.
        assert_eq!(nav_strip_scroll_delta(300.0, 100.0, 358.0), 90.0);
        assert_eq!(nav_strip_scroll_delta(258.0, 100.0, 358.0), 48.0);
        assert_eq!(nav_strip_scroll_delta(-30.0, 100.0, 358.0), -30.0);
        // A tab wider than the room between the peeks keeps its start in view.
        assert_eq!(nav_strip_scroll_delta(60.0, 400.0, 358.0), 60.0);
    }

    #[test]
    fn only_server_subtabs_explain_a_missing_settings_grant() {
        for spec in SUBTABS {
            let server = spec.group == SubtabGroup::Server;
            assert_eq!(needs_settings_grant_notice(spec.id, false), server);
            assert!(!needs_settings_grant_notice(spec.id, true));
        }
        assert!(!needs_settings_grant_notice("appearance", false));
        assert!(!needs_settings_grant_notice("profile", false));
    }

    #[test]
    fn provider_deep_links_focus_a_known_provider() {
        assert_eq!(
            route_subtab("providers/ollama", true),
            ("providers", Some("ollama"))
        );
        assert_eq!(route_subtab("providers/unknown", true), ("providers", None));
        assert_eq!(route_subtab("providers", false), ("providers", None));
        assert_eq!(route_subtab("appearance", true), ("appearance", None));
    }

    #[test]
    fn settings_defaults_cover_the_cli_provider_fields() {
        let value = settings_value(Value::Null);
        assert_eq!(value["aiProvider"], "");
        assert_eq!(value["claudeCliEnabled"], false);
        assert_eq!(value["codexCliEnabled"], false);
        assert_eq!(value["geminiAcpEnabled"], false);
        assert_eq!(value["geminiAcpAgent"], "gemini");
    }

    #[test]
    fn translated_update_heading_keeps_the_navigation_contract() {
        assert_eq!(
            af_web_core::i18n::translate("en", "Settings.systemUpdates"),
            "System updates"
        );
        assert_ne!(
            af_web_core::i18n::translate("de", "Settings.systemUpdates"),
            "System updates"
        );
        assert_eq!(bytes(1_048_576.0), "1.0 MiB");
        assert_eq!(bytes(-1.0), "Unknown");
    }
}
