//! Peer grant editor (`/?tab=cluster`, design file 36): per-area none/read/write access
//! controls, two presets, explicit directional summaries, inbound revocation, and informational
//! two-way grant offers over direct local `/api/v1/admin/peers/:id/*` routes.

use super::peers::{
    compatibility_guidance, direction_summary_for_grants, summarize_access_map,
    supports_grant_delivery, AccessLevel, AccessMapView, GrantSummaryView, LinkGrantsView,
    PeerLinkView,
};
use super::storage::{focused_element, render_template_with_mono, save_may_move_focus};
use super::{
    peer_api_request, peer_grant_offer_path, peer_grant_path, CompletionScope, DialogGate,
    MutationToken, PeerApiError, PeerErrorAlert,
};
use crate::state::app;
use crate::tabs::l10n::{tt, tt_with, Modal};
use af_web_core::i18n::translate_with;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantArea {
    Services,
    Marketplace,
    Settings,
    Files,
    Users,
    Network,
    Updates,
    Transcoding,
}

impl GrantArea {
    pub const ALL: [Self; 8] = [
        Self::Services,
        Self::Marketplace,
        Self::Settings,
        Self::Files,
        Self::Users,
        Self::Network,
        Self::Updates,
        Self::Transcoding,
    ];

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Services => "services",
            Self::Marketplace => "marketplace",
            Self::Settings => "settings",
            Self::Files => "files",
            Self::Users => "users",
            Self::Network => "network",
            Self::Updates => "updates",
            Self::Transcoding => "transcoding",
        }
    }

    pub const fn dom_id(self) -> &'static str {
        match self {
            Self::Services => "cluster-grant-area-services",
            Self::Marketplace => "cluster-grant-area-marketplace",
            Self::Settings => "cluster-grant-area-settings",
            Self::Files => "cluster-grant-area-files",
            Self::Users => "cluster-grant-area-users",
            Self::Network => "cluster-grant-area-network",
            Self::Updates => "cluster-grant-area-updates",
            Self::Transcoding => "cluster-grant-area-transcoding",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Services => "Cluster.grantAreaServices",
            Self::Marketplace => "Cluster.grantAreaMarketplace",
            Self::Settings => "Cluster.grantAreaSettings",
            Self::Files => "Cluster.grantAreaFiles",
            Self::Users => "Cluster.grantAreaUsers",
            Self::Network => "Cluster.grantAreaNetwork",
            Self::Updates => "Cluster.grantAreaUpdates",
            Self::Transcoding => "Cluster.grantAreaTranscoding",
        }
    }

    pub const fn get(self, access: &AccessMapView) -> AccessLevel {
        match self {
            Self::Services => access.services,
            Self::Marketplace => access.marketplace,
            Self::Settings => access.settings,
            Self::Files => access.files,
            Self::Users => access.users,
            Self::Network => access.network,
            Self::Updates => access.updates,
            Self::Transcoding => access.transcoding,
        }
    }

    pub fn set(self, access: &mut AccessMapView, level: AccessLevel) {
        match self {
            Self::Services => access.services = level,
            Self::Marketplace => access.marketplace = level,
            Self::Settings => access.settings = level,
            Self::Files => access.files = level,
            Self::Users => access.users = level,
            Self::Network => access.network = level,
            Self::Updates => access.updates = level,
            Self::Transcoding => access.transcoding = level,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantPreset {
    ReadOnlyAll,
    ReadWriteAll,
}

impl GrantPreset {
    pub const fn access_map(self) -> AccessMapView {
        match self {
            Self::ReadOnlyAll => AccessMapView {
                services: AccessLevel::Read,
                marketplace: AccessLevel::Read,
                settings: AccessLevel::Read,
                files: AccessLevel::Read,
                users: AccessLevel::Read,
                network: AccessLevel::Read,
                updates: AccessLevel::Read,
                transcoding: AccessLevel::Read,
            },
            Self::ReadWriteAll => AccessMapView {
                services: AccessLevel::Write,
                marketplace: AccessLevel::Write,
                settings: AccessLevel::Write,
                files: AccessLevel::Write,
                users: AccessLevel::Write,
                network: AccessLevel::Write,
                updates: AccessLevel::Write,
                transcoding: AccessLevel::Write,
            },
        }
    }
}

pub const fn access_level_value(level: AccessLevel) -> &'static str {
    match level {
        AccessLevel::None => "none",
        AccessLevel::Read => "read",
        AccessLevel::Write => "write",
    }
}

pub fn parse_access_level(value: &str) -> AccessLevel {
    match value.trim() {
        "read" => AccessLevel::Read,
        "write" => AccessLevel::Write,
        _ => AccessLevel::None,
    }
}

pub const fn access_level_label_key(level: AccessLevel) -> &'static str {
    match level {
        AccessLevel::None => "Cluster.grantLevelNone",
        AccessLevel::Read => "Cluster.grantLevelRead",
        AccessLevel::Write => "Cluster.grantLevelWrite",
    }
}

pub fn access_has_write(access: &AccessMapView) -> bool {
    GrantArea::ALL
        .iter()
        .any(|area| area.get(access).allows_write())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveGrantRequest {
    pub access: AccessMapView,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendGrantOfferResponse {
    pub sent: bool,
}

pub fn build_save_grant_request(
    access: &AccessMapView,
    has_existing_inbound: bool,
) -> Result<SaveGrantRequest, &'static str> {
    if !access.has_any_access() {
        return Err(if has_existing_inbound {
            "Cluster.validationGrantAreaOrRevoke"
        } else {
            "Cluster.validationGrantAreaRequired"
        });
    }
    Ok(SaveGrantRequest {
        access: access.clone(),
    })
}

pub fn format_grant_metadata(locale: &str, grant: &GrantSummaryView) -> Option<String> {
    let creator = grant.created_by.trim();
    let created_at = grant.created_at.trim();
    match (creator.is_empty(), created_at.is_empty()) {
        (false, false) => Some(translate_with(
            locale,
            "Cluster.grantMetadata",
            &[("creator", creator), ("created_at", created_at)],
        )),
        (true, false) => Some(translate_with(
            locale,
            "Cluster.grantMetadataCreatedOnly",
            &[("created_at", created_at)],
        )),
        _ => None,
    }
}

/// Pure form & loaded-grant state machine for the peer grant editor.
/// Preserves the operator's edited draft across typed backend errors and updates
/// both directions cleanly from server responses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrantEditorDraft {
    pub loaded: LinkGrantsView,
    pub draft: AccessMapView,
    pub confirm_revoke: bool,
    pub offer_sent: bool,
}

impl GrantEditorDraft {
    pub fn has_inbound(&self) -> bool {
        self.loaded.inbound.is_some()
    }

    pub fn has_outbound(&self) -> bool {
        self.loaded.outbound.is_some()
    }

    pub fn is_dirty(&self) -> bool {
        match self.loaded.inbound.as_ref() {
            Some(existing) => self.draft != existing.access,
            None => self.draft != AccessMapView::default(),
        }
    }

    pub fn discard_changes(&mut self) {
        self.draft = self
            .loaded
            .inbound
            .as_ref()
            .map(|grant| grant.access.clone())
            .unwrap_or_default();
    }

    pub fn apply_loaded(&mut self, view: LinkGrantsView) {
        self.draft = view
            .inbound
            .as_ref()
            .map(|grant| grant.access.clone())
            .unwrap_or_default();
        self.loaded = view;
        self.confirm_revoke = false;
    }

    pub fn apply_preset(&mut self, preset: GrantPreset) {
        self.draft = preset.access_map();
    }

    pub fn set_area(&mut self, area: GrantArea, level: AccessLevel) {
        area.set(&mut self.draft, level);
    }

    pub fn apply_save_result(&mut self, result: Result<LinkGrantsView, ()>) {
        if let Ok(view) = result {
            self.apply_loaded(view);
        }
    }

    pub fn apply_revoke_result(&mut self, result: Result<LinkGrantsView, ()>) {
        if let Ok(view) = result {
            self.apply_loaded(view);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrantLoadState {
    Idle,
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrantAction {
    Save,
    Revoke,
    Offer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GrantNotice {
    Saved { peer_name: String },
    Revoked { peer_name: String },
    OfferSent { peer_name: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrantFocusTarget {
    PrimaryEditor,
    RetryButton,
    SaveButton,
    RevokeOpenButton,
    RevokeKeepButton,
    RevokeConfirmButton,
    OfferButton,
}

fn grant_focus_selector(target: GrantFocusTarget) -> &'static str {
    match target {
        GrantFocusTarget::PrimaryEditor => "#cluster-grant-preset-ro:not([disabled])",
        GrantFocusTarget::RetryButton => "#cluster-grant-retry:not([disabled])",
        GrantFocusTarget::SaveButton => "#cluster-grant-save:not([disabled])",
        GrantFocusTarget::RevokeOpenButton => "#cluster-grant-revoke-open:not([disabled])",
        GrantFocusTarget::RevokeKeepButton => "#cluster-grant-revoke-keep:not([disabled])",
        GrantFocusTarget::RevokeConfirmButton => "#cluster-grant-revoke-confirm:not([disabled])",
        GrantFocusTarget::OfferButton => "#cluster-grant-offer:not([disabled])",
    }
}

#[cfg(target_arch = "wasm32")]
fn try_focus_grant_control(body: &web_sys::Element, selector: &str) -> bool {
    use wasm_bindgen::JsCast;

    if !body.is_connected() {
        return false;
    }
    let Some(dialog) = body.closest("dialog[open]").ok().flatten() else {
        return false;
    };
    let element = body
        .query_selector(selector)
        .ok()
        .flatten()
        .or_else(|| dialog.query_selector(selector).ok().flatten());
    let Some(element) = element else {
        return false;
    };
    let Ok(html_el) = element.dyn_into::<web_sys::HtmlElement>() else {
        return false;
    };
    if !html_el.is_connected() || html_el.matches(":disabled").unwrap_or(true) {
        return false;
    }
    let _ = html_el.focus();
    web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.active_element())
        .as_ref()
        == Some(html_el.unchecked_ref())
}

#[derive(Clone, Copy)]
struct GrantModalFocus {
    body_ref: NodeRef<leptos::html::Div>,
    timer: StoredValue<Option<gloo_timers::callback::Timeout>, LocalStorage>,
    open: RwSignal<bool>,
    target: RwSignal<Option<PeerLinkView>>,
    gate: DialogGate,
    session_epoch: RwSignal<u64>,
}

impl GrantModalFocus {
    fn clear(self) {
        self.timer.set_value(None);
    }

    #[cfg(target_arch = "wasm32")]
    fn schedule(self, token: MutationToken, peer_id: String, focus_target: GrantFocusTarget) {
        self.clear();
        let peer_id_check = peer_id.clone();
        let matches_target = move || {
            self.target
                .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id_check))
                .unwrap_or(false)
        };
        if self
            .gate
            .classify(self.session_epoch, self.open, token, matches_target)
            != CompletionScope::CurrentDialog
        {
            return;
        }
        let selector = grant_focus_selector(focus_target);
        if let Some(body) = self.body_ref.get_untracked() {
            if try_focus_grant_control(&body, selector) {
                return;
            }
        }
        let origin = focused_element();
        let timer = gloo_timers::callback::Timeout::new(0, move || {
            // The user may have moved on since the first attempt.
            if !save_may_move_focus(origin.as_ref()) {
                return;
            }
            let matches_later = move || {
                self.target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            };
            if self
                .gate
                .classify(self.session_epoch, self.open, token, matches_later)
                != CompletionScope::CurrentDialog
            {
                return;
            }
            if let Some(body) = self.body_ref.get_untracked() {
                if !try_focus_grant_control(&body, selector)
                    && focus_target == GrantFocusTarget::PrimaryEditor
                {
                    // Give the primary control a chance to become enabled after rendering.
                    let _ = try_focus_grant_control(
                        &body,
                        "#cluster-grant-revoke-open:not([disabled]), #cluster-grant-close",
                    );
                }
            }
        });
        self.timer.set_value(Some(timer));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn schedule(self, token: MutationToken, peer_id: String, focus_target: GrantFocusTarget) {
        let _ = (
            self.body_ref,
            self.timer,
            self.open,
            self.target,
            self.gate,
            self.session_epoch,
            token,
            peer_id,
            grant_focus_selector(focus_target),
        );
    }
}

#[component]
pub fn GrantEditorModal(
    open: RwSignal<bool>,
    target: RwSignal<Option<PeerLinkView>>,
    on_refresh: Callback<()>,
) -> impl IntoView {
    let context = app();
    let load_state = RwSignal::new(GrantLoadState::Idle);
    let load_error = RwSignal::new(None::<PeerApiError>);
    let mutation_error = RwSignal::new(None::<PeerApiError>);
    let status_notice = RwSignal::new(None::<GrantNotice>);
    let active_action = RwSignal::new(None::<GrantAction>);
    let draft = RwSignal::new(GrantEditorDraft::default());
    let gate = DialogGate::new();
    let body_ref = NodeRef::<leptos::html::Div>::new();
    let focus = GrantModalFocus {
        body_ref,
        timer: StoredValue::new_local(None::<gloo_timers::callback::Timeout>),
        open,
        target,
        gate,
        session_epoch: context.session_epoch,
    };
    let last_session =
        StoredValue::new((false, None::<String>, context.session_epoch.get_untracked()));

    on_cleanup(move || {
        focus.clear();
    });

    let start_fetch = move |peer_id: String| {
        if !context.is_admin() {
            return;
        }
        focus.clear();
        load_error.set(None);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(None);
        load_state.set(GrantLoadState::Loading);
        let path = peer_grant_path(&peer_id);
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            // Read inside the task, not before it: the task runs after the dialog's open effect has
            // placed its initial focus, so this is where focus stays unless the user moves it.
            let origin = focused_element();
            let result = peer_api_request::<LinkGrantsView>(&path, "GET", None).await;
            match gate.classify(context.session_epoch, open, token, || {
                target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            }) {
                CompletionScope::ExpiredSession | CompletionScope::StaleDialog => return,
                CompletionScope::CurrentDialog => {}
            }
            busy_guard.release();
            // Decided before the state update swaps the loading line for the editor.
            let may_move_focus = save_may_move_focus(origin.as_ref());
            match result {
                Ok(view) => {
                    draft.update(|d| d.apply_loaded(view));
                    load_error.set(None);
                    load_state.set(GrantLoadState::Ready);
                    if may_move_focus {
                        focus.schedule(token, peer_id, GrantFocusTarget::PrimaryEditor);
                    }
                }
                Err(api_err) => {
                    load_error.set(Some(api_err));
                    load_state.set(GrantLoadState::Failed);
                    if may_move_focus {
                        focus.schedule(token, peer_id, GrantFocusTarget::RetryButton);
                    }
                }
            }
        });
    };

    Effect::new(move |_| {
        let is_open = open.get();
        let epoch = context.session_epoch.get();
        let target_id = if is_open {
            target.with(|peer| peer.as_ref().map(|p| p.id.clone()))
        } else {
            None
        };
        let next_session = (is_open, target_id.clone(), epoch);
        if last_session.get_value() == next_session {
            return;
        }
        last_session.set_value(next_session);
        focus.clear();
        gate.reset();
        load_error.set(None);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(None);
        draft.set(GrantEditorDraft::default());

        if let (true, Some(peer_id)) = (is_open, target_id) {
            start_fetch(peer_id);
        } else {
            load_state.set(GrantLoadState::Idle);
        }
    });

    let retry_fetch = move || {
        if gate.is_busy_untracked() || !context.is_admin() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        gate.reset();
        start_fetch(peer.id);
    };

    let submit_save = move || {
        if gate.is_busy_untracked()
            || !context.is_admin()
            || load_state.get_untracked() != GrantLoadState::Ready
        {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        if !supports_grant_delivery(&peer) {
            return;
        }
        let snapshot = draft.get_untracked();
        let req = match build_save_grant_request(&snapshot.draft, snapshot.has_inbound()) {
            Ok(req) => req,
            Err(key) => {
                status_notice.set(None);
                mutation_error.set(Some(PeerApiError::client(tt_with(
                    context,
                    key,
                    &[("peer", &peer.name)],
                ))));
                return;
            }
        };
        let body = match serde_json::to_value(&req) {
            Ok(val) => val,
            Err(err) => {
                mutation_error.set(Some(PeerApiError::client(err.to_string())));
                return;
            }
        };
        let peer_id = peer.id.clone();
        let peer_name = peer.name.clone();
        let path = peer_grant_path(&peer.id);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(Some(GrantAction::Save));
        let origin = focused_element();
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result = peer_api_request::<LinkGrantsView>(&path, "PUT", Some(&body)).await;
            match gate.classify(context.session_epoch, open, token, || {
                target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            }) {
                CompletionScope::ExpiredSession => return,
                CompletionScope::StaleDialog => {
                    if result.is_ok() {
                        on_refresh.run(());
                    }
                    return;
                }
                CompletionScope::CurrentDialog => {}
            }
            active_action.set(None);
            busy_guard.release();
            match result {
                Ok(updated) => {
                    draft.update(|d| d.apply_save_result(Ok(updated)));
                    status_notice.set(Some(GrantNotice::Saved {
                        peer_name: peer_name.clone(),
                    }));
                    on_refresh.run(());
                    context.toast_with("Cluster.grantSavedToast", &[("peer", &peer_name)], false);
                    // Saving cleans the draft, which disables Save grant; move focus to the primary
                    // editor control unless the user has already moved on.
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, GrantFocusTarget::PrimaryEditor);
                    }
                }
                Err(api_err) => {
                    // Preserve edited area selections so the admin can adjust and retry.
                    draft.update(|d| d.apply_save_result(Err(())));
                    mutation_error.set(Some(api_err));
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, GrantFocusTarget::SaveButton);
                    }
                }
            }
        });
    };

    let confirm_revoke = move || {
        if gate.is_busy_untracked()
            || !context.is_admin()
            || load_state.get_untracked() != GrantLoadState::Ready
        {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let peer_id = peer.id.clone();
        let peer_name = peer.name.clone();
        let path = peer_grant_path(&peer.id);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(Some(GrantAction::Revoke));
        let origin = focused_element();
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result = peer_api_request::<LinkGrantsView>(&path, "DELETE", None).await;
            match gate.classify(context.session_epoch, open, token, || {
                target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            }) {
                CompletionScope::ExpiredSession => return,
                CompletionScope::StaleDialog => {
                    if result.is_ok() {
                        on_refresh.run(());
                    }
                    return;
                }
                CompletionScope::CurrentDialog => {}
            }
            active_action.set(None);
            busy_guard.release();
            match result {
                Ok(updated) => {
                    draft.update(|d| d.apply_revoke_result(Ok(updated)));
                    status_notice.set(Some(GrantNotice::Revoked {
                        peer_name: peer_name.clone(),
                    }));
                    on_refresh.run(());
                    context.toast_with("Cluster.grantRevokedToast", &[("peer", &peer_name)], false);
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, GrantFocusTarget::PrimaryEditor);
                    }
                }
                Err(api_err) => {
                    draft.update(|d| d.apply_revoke_result(Err(())));
                    mutation_error.set(Some(api_err));
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, GrantFocusTarget::RevokeConfirmButton);
                    }
                }
            }
        });
    };

    let send_offer = move || {
        if gate.is_busy_untracked()
            || !context.is_admin()
            || load_state.get_untracked() != GrantLoadState::Ready
        {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        if !supports_grant_delivery(&peer) {
            return;
        }
        let peer_id = peer.id.clone();
        let peer_name = peer.name.clone();
        let path = peer_grant_offer_path(&peer.id);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(Some(GrantAction::Offer));
        let origin = focused_element();
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result = peer_api_request::<SendGrantOfferResponse>(&path, "POST", None).await;
            match gate.classify(context.session_epoch, open, token, || {
                target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            }) {
                CompletionScope::ExpiredSession | CompletionScope::StaleDialog => return,
                CompletionScope::CurrentDialog => {}
            }
            active_action.set(None);
            busy_guard.release();
            match result {
                Ok(resp) if resp.sent => {
                    draft.update(|d| d.offer_sent = true);
                    status_notice.set(Some(GrantNotice::OfferSent {
                        peer_name: peer_name.clone(),
                    }));
                    context.toast_with(
                        "Cluster.grantOfferSentToast",
                        &[("peer", &peer_name)],
                        false,
                    );
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, GrantFocusTarget::OfferButton);
                    }
                }
                Ok(_) => {
                    mutation_error.set(Some(PeerApiError::client(tt_with(
                        context,
                        "Cluster.grantOfferNotSentError",
                        &[("peer", &peer_name)],
                    ))));
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, GrantFocusTarget::OfferButton);
                    }
                }
                Err(api_err) => {
                    mutation_error.set(Some(api_err));
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, GrantFocusTarget::OfferButton);
                    }
                }
            }
        });
    };

    let modal_title = Signal::derive(move || {
        let name = target.with(|peer| peer.as_ref().map(|p| p.name.clone()).unwrap_or_default());
        tt_with(context, "Cluster.grantModalTitle", &[("peer", &name)])
    });

    let has_inbound = Memo::new(move |_| draft.with(GrantEditorDraft::has_inbound));
    let has_outbound = Memo::new(move |_| draft.with(GrantEditorDraft::has_outbound));
    let is_dirty = Memo::new(move |_| draft.with(GrantEditorDraft::is_dirty));
    let draft_has_write = Memo::new(move |_| draft.with(|d| access_has_write(&d.draft)));
    let peer_name_memo = Memo::new(move |_| {
        target.with(|peer| peer.as_ref().map(|p| p.name.clone()).unwrap_or_default())
    });
    let peer_is_down =
        Memo::new(move |_| target.with(|peer| peer.as_ref().is_some_and(|p| p.state == "down")));

    let delivery_supported =
        Memo::new(move |_| target.with(|peer| peer.as_ref().is_some_and(supports_grant_delivery)));

    view! {
        <Modal open=open title=modal_title>
            <div node_ref=body_ref class="af-v2-modal-body af-cluster-modal-body af-cluster-grant-modal">
                {move || {
                    if delivery_supported.get() {
                        return None;
                    }
                    let locale = crate::tabs::l10n::locale(context);
                    let hint = target.with(|peer| {
                        peer.as_ref().and_then(|peer| compatibility_guidance(&locale, peer))
                    });
                    hint.map(|text| view! {
                        <div role="status" class="af-v2-callout" data-tone="warn">
                            <Icon name=IconName::TriangleAlert />
                            <p class="af-v2-callout-body">{text}</p>
                        </div>
                    })
                }}
                <Show when=move || peer_is_down.get()>
                    <div role="status" class="af-v2-callout" data-tone="warn">
                        <Icon name=IconName::TriangleAlert />
                        <p class="af-v2-callout-body">
                            {move || {
                                let peer = peer_name_memo.get();
                                tt_with(context, "Cluster.grantDownWarning", &[("peer", &peer)])
                            }}
                        </p>
                    </div>
                </Show>

                <Show when=move || load_state.get() == GrantLoadState::Loading>
                    <p role="status" class="af-cluster-inline-loading">
                        {move || tt(context, "Cluster.grantLoading")}
                    </p>
                </Show>

                <Show when=move || load_state.get() == GrantLoadState::Failed>
                    <div class="af-cluster-stack">
                        <PeerErrorAlert error=load_error />
                        <div class="af-cluster-modal-footer">
                            <button
                                id="cluster-grant-retry"
                                type="button"
                                data-af-autofocus="true"
                                class="af-v2-btn-primary af-v2-btn-primary--sm"
                                disabled=move || gate.is_busy()
                                on:click=move |_| retry_fetch()
                            >
                                {move || tt(context, "Common.retry")}
                            </button>
                        </div>
                    </div>
                </Show>

                <Show when=move || load_state.get() == GrantLoadState::Ready>
                    <div class="af-cluster-modal-sections">
                        <div class="af-v2-panel af-cluster-modal-summary">
                            <span class="af-v2-fact-label">
                                {move || tt(context, "Cluster.grantDirectionOverviewHeading")}
                            </span>
                            <p class="af-cluster-summary-val">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    let peer = peer_name_memo.get();
                                    draft.with(|d| {
                                        direction_summary_for_grants(&locale, &peer, &d.loaded)
                                    })
                                }}
                            </p>
                        </div>

                        <PeerErrorAlert
                            error=mutation_error
                            on_dismiss=Callback::new(move |()| mutation_error.set(None))
                        />

                        {move || {
                            status_notice.get().map(|notice| {
                                let text = match notice {
                                    GrantNotice::Saved { peer_name } => tt_with(
                                        context,
                                        "Cluster.grantSavedStatus",
                                        &[("peer", &peer_name)],
                                    ),
                                    GrantNotice::Revoked { peer_name } => tt_with(
                                        context,
                                        "Cluster.grantRevokedStatus",
                                        &[("peer", &peer_name)],
                                    ),
                                    GrantNotice::OfferSent { peer_name } => tt_with(
                                        context,
                                        "Cluster.grantOfferSentStatus",
                                        &[("peer", &peer_name)],
                                    ),
                                };
                                view! {
                                    <div
                                        role="status"
                                        class="af-v2-callout"
                                        data-tone="ok"
                                    >
                                        <Icon name=IconName::Check />
                                        <p class="af-v2-callout-body">{text}</p>
                                    </div>
                                }
                            })
                        }}

                        <section
                            aria-labelledby="cluster-grant-inbound-heading"
                            class="af-cluster-modal-sec"
                        >
                            <div class="af-cluster-modal-sec-head">
                                <div class="af-cluster-modal-sec-title-row">
                                    <h3
                                        id="cluster-grant-inbound-heading"
                                        class="af-cluster-modal-sec-title"
                                    >
                                        {move || {
                                            let peer = peer_name_memo.get();
                                            tt_with(
                                                context,
                                                "Cluster.grantInboundHeading",
                                                &[("peer", &peer)],
                                            )
                                        }}
                                    </h3>
                                    <div class="af-cluster-badge-row">
                                        <span class="af-v2-chip af-cluster-chip-inline">
                                            {move || tt(context, "Cluster.grantInboundEditableBadge")}
                                        </span>
                                        {move || {
                                            if has_inbound.get() {
                                                view! {
                                                    <span
                                                        class="af-v2-chip af-cluster-chip-inline"
                                                        data-tone="ok"
                                                    >
                                                        <span class="af-v2-dot" data-tone="ok" aria-hidden="true"></span>
                                                        {move || tt(context, "Cluster.grantInboundActiveBadge")}
                                                    </span>
                                                }
                                                .into_any()
                                            } else {
                                                view! {
                                                    <span class="af-v2-chip af-cluster-chip-inline">
                                                        {move || tt(context, "Cluster.grantInboundNoneBadge")}
                                                    </span>
                                                }
                                                .into_any()
                                            }
                                        }}
                                    </div>
                                </div>
                                <p class="af-v2-section-desc">
                                    {move || {
                                        let peer = peer_name_memo.get();
                                        tt_with(
                                            context,
                                            "Cluster.grantInboundDescription",
                                            &[("peer", &peer)],
                                        )
                                    }}
                                </p>
                                {move || {
                                    let meta = draft.with(|d| {
                                        let g = d.loaded.inbound.as_ref()?;
                                        let creator = g.created_by.trim().to_string();
                                        let created_at = g.created_at.trim().to_string();
                                        (!created_at.is_empty()).then_some((creator, created_at))
                                    })?;
                                    let (creator, created_at) = meta;
                                    Some(if creator.is_empty() {
                                        view! {
                                            <p class="af-cluster-submeta af-cluster-tabular">
                                                {tt_with(
                                                    context,
                                                    "Cluster.grantMetadataCreatedOnly",
                                                    &[("created_at", &created_at)],
                                                )}
                                            </p>
                                        }
                                        .into_any()
                                    } else {
                                        let tpl = tt_with(
                                            context,
                                            "Cluster.grantMetadata",
                                            &[("created_at", &created_at)],
                                        );
                                        view! {
                                            <p class="af-cluster-submeta af-cluster-tabular">
                                                {render_template_with_mono(
                                                    &tpl,
                                                    &[("creator", &creator)],
                                                )}
                                            </p>
                                        }
                                        .into_any()
                                    })
                                }}
                            </div>

                            <form
                                class="af-cluster-stack"
                                on:submit=move |event| {
                                    event.prevent_default();
                                    submit_save();
                                }
                            >
                                <div class="af-cluster-preset-bar">
                                    <div class="af-cluster-preset-row">
                                        <span class="af-v2-fact-label af-cluster-preset-label">
                                            {move || tt(context, "Cluster.grantPresetsLabel")}
                                        </span>
                                        <div class="af-cluster-preset-actions" role="group" aria-label=move || tt(context, "Cluster.grantPresetsLabel")>
                                            <button
                                                id="cluster-grant-preset-ro"
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm"
                                                data-af-autofocus="true"
                                                disabled=move || gate.is_busy() || !delivery_supported.get()
                                                on:click=move |_| {
                                                    mutation_error.set(None);
                                                    draft.update(|d| {
                                                        d.apply_preset(GrantPreset::ReadOnlyAll)
                                                    });
                                                }
                                            >
                                                {move || tt(context, "Cluster.accessReadOnlyAll")}
                                            </button>
                                            <button
                                                id="cluster-grant-preset-rw"
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm"
                                                disabled=move || gate.is_busy() || !delivery_supported.get()
                                                on:click=move |_| {
                                                    mutation_error.set(None);
                                                    draft.update(|d| {
                                                        d.apply_preset(GrantPreset::ReadWriteAll)
                                                    });
                                                }
                                            >
                                                {move || tt(context, "Cluster.accessReadWriteAll")}
                                            </button>
                                        </div>
                                    </div>
                                    <p class="af-cluster-submeta">
                                        {move || tt(context, "Cluster.grantPresetsHint")}
                                    </p>
                                </div>

                                <fieldset class="af-cluster-fieldset">
                                    <legend class="sr-only">
                                        {move || {
                                            let peer = peer_name_memo.get();
                                            tt_with(
                                                context,
                                                "Cluster.grantAreasLegend",
                                                &[("peer", &peer)],
                                            )
                                        }}
                                    </legend>
                                    <div class="af-v2-panel af-cluster-grant-grid">
                                        {GrantArea::ALL
                                            .into_iter()
                                            .map(|area| {
                                                view! {
                                                    <div class="af-v2-field af-cluster-grant-cell">
                                                        <label for=area.dom_id()>
                                                            {move || tt(context, area.label_key())}
                                                        </label>
                                                        <select
                                                            id=area.dom_id()
                                                            class="af-v2-select"
                                                            disabled=move || gate.is_busy() || !delivery_supported.get()
                                                            prop:value=move || {
                                                                draft.with(|d| {
                                                                    access_level_value(area.get(&d.draft))
                                                                })
                                                            }
                                                            on:change=move |event| {
                                                                let level = parse_access_level(
                                                                    &event_target_value(&event),
                                                                );
                                                                mutation_error.set(None);
                                                                draft.update(|d| {
                                                                    d.set_area(area, level)
                                                                });
                                                            }
                                                        >
                                                            <option value="none">
                                                                {move || tt(context, "Cluster.grantLevelNone")}
                                                            </option>
                                                            <option value="read">
                                                                {move || tt(context, "Cluster.grantLevelRead")}
                                                            </option>
                                                            <option value="write">
                                                                {move || tt(context, "Cluster.grantLevelWrite")}
                                                            </option>
                                                        </select>
                                                    </div>
                                                }
                                            })
                                            .collect_view()}
                                    </div>
                                </fieldset>

                                <Show when=move || draft_has_write.get()>
                                    <div class="af-v2-callout" data-tone="warn">
                                        <Icon name=IconName::TriangleAlert />
                                        <p class="af-v2-callout-body">
                                            {move || {
                                                let peer = peer_name_memo.get();
                                                tt_with(
                                                    context,
                                                    "Cluster.grantWriteCaution",
                                                    &[("peer", &peer)],
                                                )
                                            }}
                                        </p>
                                    </div>
                                </Show>

                                <div class="af-cluster-modal-footer">
                                    <Show when=move || {
                                        is_dirty.get()
                                            || active_action.get() == Some(GrantAction::Save)
                                    }>
                                        <button
                                            id="cluster-grant-discard"
                                            type="button"
                                            class="af-v2-btn af-v2-btn--sm"
                                            disabled=move || gate.is_busy()
                                            on:click=move |_| {
                                                mutation_error.set(None);
                                                status_notice.set(None);
                                                draft.update(GrantEditorDraft::discard_changes);
                                                if let Some(peer) = target.get_untracked() {
                                                    let token =
                                                        gate.current_token(context.session_epoch);
                                                    focus.schedule(
                                                        token,
                                                        peer.id,
                                                        GrantFocusTarget::PrimaryEditor,
                                                    );
                                                }
                                            }
                                        >
                                            {move || tt(context, "Common.discardChanges")}
                                        </button>
                                    </Show>
                                    <button
                                        id="cluster-grant-save"
                                        type="submit"
                                        class="af-v2-btn-primary af-v2-btn-primary--sm"
                                        disabled=move || {
                                            gate.is_busy()
                                                || !delivery_supported.get()
                                                || !is_dirty.get()
                                        }
                                    >
                                        {move || {
                                            if active_action.get() == Some(GrantAction::Save) {
                                                tt(context, "Common.saving")
                                            } else {
                                                tt(context, "Cluster.saveGrantAction")
                                            }
                                        }}
                                    </button>
                                </div>
                            </form>

                            <Show when=move || has_inbound.get()>
                                <div class="af-v2-callout" data-tone="bad">
                                    <Icon name=IconName::TriangleAlert />
                                    <div class="min-w-0">
                                        <h4 class="af-v2-callout-title">
                                            {move || tt(context, "Cluster.revokeGrantSectionHeading")}
                                        </h4>
                                        <p class="af-v2-callout-body">
                                            {move || {
                                                let peer = peer_name_memo.get();
                                                tt_with(
                                                    context,
                                                    "Cluster.revokeGrantLinkKeptNote",
                                                    &[("peer", &peer)],
                                                )
                                            }}
                                        </p>
                                        <Show when=move || draft.with(|d| d.confirm_revoke)>
                                            <p class="af-cluster-danger-prompt">
                                                {move || {
                                                    let peer = peer_name_memo.get();
                                                    tt_with(
                                                        context,
                                                        "Cluster.revokeGrantConfirmPrompt",
                                                        &[("peer", &peer)],
                                                    )
                                                }}
                                            </p>
                                        </Show>
                                    </div>
                                    <div class="af-v2-callout-actions">
                                        <Show
                                            when=move || draft.with(|d| d.confirm_revoke)
                                            fallback=move || {
                                                view! {
                                                    <button
                                                        id="cluster-grant-revoke-open"
                                                        type="button"
                                                        class="af-v2-btn af-v2-btn--sm"
                                                        data-tone="danger"
                                                        disabled=move || gate.is_busy()
                                                        aria-label=move || {
                                                            let peer = peer_name_memo.get();
                                                            tt_with(
                                                                context,
                                                                "Cluster.revokeGrantAria",
                                                                &[("peer", &peer)],
                                                            )
                                                        }
                                                        on:click=move |_| {
                                                            mutation_error.set(None);
                                                            draft.update(|d| d.confirm_revoke = true);
                                                            if let Some(peer) = target.get_untracked() {
                                                                let token = gate
                                                                    .current_token(context.session_epoch);
                                                                focus.schedule(
                                                                    token,
                                                                    peer.id,
                                                                    GrantFocusTarget::RevokeKeepButton,
                                                                );
                                                            }
                                                        }
                                                    >
                                                        {move || tt(context, "Cluster.revokeGrantAction")}
                                                    </button>
                                                }
                                            }
                                        >
                                            <button
                                                id="cluster-grant-revoke-keep"
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm"
                                                data-variant="ghost"
                                                disabled=move || gate.is_busy()
                                                on:click=move |_| {
                                                    draft.update(|d| d.confirm_revoke = false);
                                                    if let Some(peer) = target.get_untracked() {
                                                        let token = gate
                                                            .current_token(context.session_epoch);
                                                        focus.schedule(
                                                            token,
                                                            peer.id,
                                                            GrantFocusTarget::RevokeOpenButton,
                                                        );
                                                    }
                                                }
                                            >
                                                {move || tt(context, "Cluster.revokeGrantKeepAction")}
                                            </button>
                                            <button
                                                id="cluster-grant-revoke-confirm"
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm"
                                                data-tone="danger"
                                                disabled=move || gate.is_busy()
                                                on:click=move |_| confirm_revoke()
                                            >
                                                {move || {
                                                    if active_action.get()
                                                        == Some(GrantAction::Revoke)
                                                    {
                                                        tt(context, "Cluster.revokingGrant")
                                                    } else {
                                                        tt(
                                                            context,
                                                            "Cluster.revokeGrantConfirmAction",
                                                        )
                                                    }
                                                }}
                                            </button>
                                        </Show>
                                    </div>
                                </div>
                            </Show>
                        </section>

                        <section
                            aria-labelledby="cluster-grant-outbound-heading"
                            class="af-cluster-modal-sec af-cluster-modal-sec--divided"
                        >
                            <div class="af-cluster-modal-sec-head">
                                <div class="af-cluster-modal-sec-title-row">
                                    <h3
                                        id="cluster-grant-outbound-heading"
                                        class="af-cluster-modal-sec-title"
                                    >
                                        {move || {
                                            let peer = peer_name_memo.get();
                                            tt_with(
                                                context,
                                                "Cluster.grantOutboundHeading",
                                                &[("peer", &peer)],
                                            )
                                        }}
                                    </h3>
                                    <div class="af-cluster-badge-row">
                                        <span class="af-v2-chip af-cluster-chip-inline">
                                            {move || tt(context, "Cluster.grantOutboundReadOnlyBadge")}
                                        </span>
                                        {move || {
                                            if has_outbound.get() {
                                                view! {
                                                    <span
                                                        class="af-v2-chip af-cluster-chip-inline"
                                                        data-tone="ok"
                                                    >
                                                        <span class="af-v2-dot" data-tone="ok" aria-hidden="true"></span>
                                                        {move || tt(context, "Cluster.grantOutboundActiveBadge")}
                                                    </span>
                                                }
                                                .into_any()
                                            } else {
                                                view! {
                                                    <span class="af-v2-chip af-cluster-chip-inline">
                                                        {move || tt(context, "Cluster.grantOutboundNoneBadge")}
                                                    </span>
                                                }
                                                .into_any()
                                            }
                                        }}
                                    </div>
                                </div>
                                <p class="af-v2-section-desc">
                                    {move || {
                                        let peer = peer_name_memo.get();
                                        tt_with(
                                            context,
                                            "Cluster.grantOutboundDescription",
                                            &[("peer", &peer)],
                                        )
                                    }}
                                </p>
                            </div>

                            {move || {
                                let locale = crate::tabs::l10n::locale(context);
                                let peer = peer_name_memo.get();
                                match draft.with(|d| d.loaded.outbound.clone()) {
                                    Some(grant) => {
                                        let summary = summarize_access_map(&locale, &grant.access);
                                        let creator = grant.created_by.trim().to_string();
                                        let created_at = grant.created_at.trim().to_string();
                                        let area_levels: Vec<(&'static str, AccessLevel)> =
                                            GrantArea::ALL
                                                .into_iter()
                                                .map(|area| (area.label_key(), area.get(&grant.access)))
                                                .collect();
                                        view! {
                                            <div class="af-cluster-stack-sm">
                                                <div class="af-cluster-stack-xs">
                                                    <p class="af-cluster-summary-val">{summary}</p>
                                                    {(!created_at.is_empty()).then(|| {
                                                        if creator.is_empty() {
                                                            view! {
                                                                <p class="af-cluster-submeta af-cluster-tabular">
                                                                    {tt_with(
                                                                        context,
                                                                        "Cluster.grantMetadataCreatedOnly",
                                                                        &[("created_at", &created_at)],
                                                                    )}
                                                                </p>
                                                            }
                                                            .into_any()
                                                        } else {
                                                            let tpl = tt_with(
                                                                context,
                                                                "Cluster.grantMetadata",
                                                                &[("created_at", &created_at)],
                                                            );
                                                            view! {
                                                                <p class="af-cluster-submeta af-cluster-tabular">
                                                                    {render_template_with_mono(
                                                                        &tpl,
                                                                        &[("creator", &creator)],
                                                                    )}
                                                                </p>
                                                            }
                                                            .into_any()
                                                        }
                                                    })}
                                                </div>
                                                <dl class="af-v2-panel af-cluster-grant-ro-grid">
                                                    {area_levels
                                                        .into_iter()
                                                        .map(|(label_key, level)| {
                                                            let level_key = access_level_label_key(level);
                                                            // A permission level is neither a
                                                            // health state nor a selection, so it
                                                            // carries no status tone.
                                                            let value_class = if level == AccessLevel::Write {
                                                                "af-cluster-grant-ro-value"
                                                            } else {
                                                                "af-cluster-grant-ro-value af-cluster-muted"
                                                            };
                                                            view! {
                                                                <div class="af-cluster-grant-ro-row">
                                                                    <dt class="af-cluster-grant-ro-label">
                                                                        {move || tt(context, label_key)}
                                                                    </dt>
                                                                    <dd class=value_class>
                                                                        {move || tt(context, level_key)}
                                                                    </dd>
                                                                </div>
                                                            }
                                                        })
                                                        .collect_view()}
                                                </dl>
                                            </div>
                                        }
                                        .into_any()
                                    }
                                    None => view! {
                                        <div class="af-v2-panel af-v2-empty af-cluster-empty-compact">
                                            <p>
                                                {translate_with(
                                                    &locale,
                                                    "Cluster.grantOutboundEmpty",
                                                    &[("peer", &peer)],
                                                )}
                                            </p>
                                        </div>
                                    }
                                    .into_any(),
                                }
                            }}

                            <div class="af-v2-panel af-v2-rows">
                                <div class="af-v2-row">
                                    <div class="af-cluster-row-copy">
                                        <h4 class="af-v2-row-title">
                                            {move || tt(context, "Cluster.grantOfferHeading")}
                                        </h4>
                                        <p class="af-v2-row-desc">
                                            {move || {
                                                let peer = peer_name_memo.get();
                                                tt_with(
                                                    context,
                                                    "Cluster.grantOfferDescription",
                                                    &[("peer", &peer)],
                                                )
                                            }}
                                        </p>
                                    </div>
                                    <div class="af-cluster-row-ctl">
                                        <button
                                            id="cluster-grant-offer"
                                            type="button"
                                            class="af-v2-btn af-v2-btn--sm"
                                            disabled=move || gate.is_busy() || !delivery_supported.get()
                                            aria-label=move || {
                                                (active_action.get() != Some(GrantAction::Offer))
                                                    .then(|| {
                                                        let peer = peer_name_memo.get();
                                                        tt_with(
                                                            context,
                                                            "Cluster.sendGrantOfferAria",
                                                            &[("peer", &peer)],
                                                        )
                                                    })
                                            }
                                            on:click=move |_| send_offer()
                                        >
                                            {move || {
                                                if active_action.get() == Some(GrantAction::Offer) {
                                                    tt(context, "Cluster.sendingGrantOffer")
                                                } else {
                                                    tt(context, "Cluster.sendGrantOfferAction")
                                                }
                                            }}
                                        </button>
                                    </div>
                                </div>
                            </div>
                        </section>
                    </div>
                </Show>
            </div>

            <div class="af-modal-footer">
                <button
                    id="cluster-grant-close"
                    type="button"
                    class="af-v2-btn af-v2-btn--sm"
                    data-variant="ghost"
                    on:click=move |_| open.set(false)
                >
                    {move || tt(context, "Cluster.grantCloseAction")}
                </button>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::i18n::translate;
    use serde_json::json;

    #[test]
    fn presets_fill_all_eight_areas() {
        let ro = GrantPreset::ReadOnlyAll.access_map();
        for area in GrantArea::ALL {
            assert_eq!(area.get(&ro), AccessLevel::Read);
        }
        assert!(!access_has_write(&ro));

        let rw = GrantPreset::ReadWriteAll.access_map();
        for area in GrantArea::ALL {
            assert_eq!(area.get(&rw), AccessLevel::Write);
        }
        assert!(access_has_write(&rw));

        let mut custom = ro.clone();
        GrantArea::Services.set(&mut custom, AccessLevel::Write);
        assert_ne!(custom, ro);
        assert_ne!(custom, rw);
        assert!(access_has_write(&custom));
    }

    #[test]
    fn save_grant_request_serializes_exact_wire_contract_and_rejects_all_none() {
        assert_eq!(
            build_save_grant_request(&AccessMapView::default(), false).unwrap_err(),
            "Cluster.validationGrantAreaRequired"
        );
        assert_eq!(
            build_save_grant_request(&AccessMapView::default(), true).unwrap_err(),
            "Cluster.validationGrantAreaOrRevoke"
        );

        let mut access = AccessMapView::default();
        GrantArea::Services.set(&mut access, AccessLevel::Read);
        GrantArea::Marketplace.set(&mut access, AccessLevel::Write);
        GrantArea::Transcoding.set(&mut access, AccessLevel::Write);

        let req = build_save_grant_request(&access, false).unwrap();
        let encoded = serde_json::to_value(&req).unwrap();
        assert_eq!(
            encoded,
            json!({
                "access": {
                    "services": "read",
                    "marketplace": "write",
                    "settings": "none",
                    "files": "none",
                    "users": "none",
                    "network": "none",
                    "updates": "none",
                    "transcoding": "write"
                }
            })
        );
    }

    #[test]
    fn grant_editor_draft_retains_edits_on_error_and_preserves_outbound_on_inbound_revoke() {
        let outbound = GrantSummaryView {
            id: "g-out".into(),
            run_as_user_id: 99,
            access: GrantPreset::ReadWriteAll.access_map(),
            created_by: "remote-admin".into(),
            created_at: "2026-11-23T12:00:00Z".into(),
        };
        let inbound = GrantSummaryView {
            id: "g-in".into(),
            run_as_user_id: 42,
            access: AccessMapView {
                services: AccessLevel::Read,
                ..Default::default()
            },
            created_by: "alice".into(),
            created_at: "2026-11-23T12:05:00Z".into(),
        };

        let mut state = GrantEditorDraft::default();
        state.apply_loaded(LinkGrantsView {
            inbound: Some(inbound.clone()),
            outbound: Some(outbound.clone()),
        });
        assert!(state.has_inbound());
        assert!(state.has_outbound());
        assert_eq!(state.draft.services, AccessLevel::Read);
        assert_eq!(state.draft.files, AccessLevel::None);

        // User edits draft and encounters a typed save error: draft MUST stay intact.
        state.set_area(GrantArea::Files, AccessLevel::Write);
        state.set_area(GrantArea::Updates, AccessLevel::Read);
        state.apply_save_result(Err(()));
        assert_eq!(state.draft.services, AccessLevel::Read);
        assert_eq!(state.draft.files, AccessLevel::Write);
        assert_eq!(state.draft.updates, AccessLevel::Read);
        assert_eq!(state.loaded.inbound, Some(inbound));
        assert_eq!(state.loaded.outbound, Some(outbound.clone()));

        // Revoking inbound clears only inbound and leaves outbound untouched.
        state.confirm_revoke = true;
        state.apply_revoke_result(Ok(LinkGrantsView {
            inbound: None,
            outbound: Some(outbound.clone()),
        }));
        assert!(!state.has_inbound());
        assert!(state.has_outbound());
        assert!(!state.confirm_revoke);
        assert_eq!(state.draft, AccessMapView::default());
        assert_eq!(state.loaded.outbound, Some(outbound));
        assert!(!state.is_dirty());
    }

    #[test]
    fn grant_editor_draft_tracks_dirty_state_and_discards_changes() {
        let mut state = GrantEditorDraft::default();
        assert!(!state.is_dirty());

        let inbound = GrantSummaryView {
            id: "g-in".into(),
            run_as_user_id: 42,
            access: AccessMapView {
                services: AccessLevel::Read,
                ..Default::default()
            },
            created_by: "alice".into(),
            created_at: "2026-11-23T12:05:00Z".into(),
        };
        state.apply_loaded(LinkGrantsView {
            inbound: Some(inbound.clone()),
            outbound: None,
        });
        assert!(!state.is_dirty());

        state.set_area(GrantArea::Files, AccessLevel::Write);
        assert!(state.is_dirty());

        state.discard_changes();
        assert!(!state.is_dirty());
        assert_eq!(state.draft, inbound.access);

        // No existing inbound grant: dirty only when at least one area is non-none.
        state.apply_loaded(LinkGrantsView::default());
        assert!(!state.is_dirty());
        state.apply_preset(GrantPreset::ReadOnlyAll);
        assert!(state.is_dirty());
        state.discard_changes();
        assert!(!state.is_dirty());
        assert_eq!(state.draft, AccessMapView::default());
    }

    #[test]
    fn parses_grant_offer_response_and_grant_metadata() {
        let resp: SendGrantOfferResponse = serde_json::from_value(json!({ "sent": true })).unwrap();
        assert!(resp.sent);

        let not_sent: SendGrantOfferResponse =
            serde_json::from_value(json!({ "sent": false })).unwrap();
        assert!(!not_sent.sent);

        let grant = GrantSummaryView {
            id: "g-1".into(),
            run_as_user_id: 7,
            access: GrantPreset::ReadOnlyAll.access_map(),
            created_by: "alice".into(),
            created_at: "2026-11-23T13:00:00Z".into(),
        };
        assert_eq!(
            format_grant_metadata("en", &grant).as_deref(),
            Some("Granted by alice · 2026-11-23 13:00 UTC")
        );
        let no_creator = GrantSummaryView {
            created_by: String::new(),
            ..grant
        };
        assert_eq!(
            format_grant_metadata("en", &no_creator).as_deref(),
            Some("Granted 2026-11-23 13:00 UTC")
        );
    }

    #[test]
    fn access_level_parsing_and_focus_selectors_cover_every_variant() {
        for (raw, expected) in [
            ("none", AccessLevel::None),
            ("read", AccessLevel::Read),
            ("write", AccessLevel::Write),
            ("unknown", AccessLevel::None),
        ] {
            assert_eq!(parse_access_level(raw), expected);
        }
        for level in [AccessLevel::None, AccessLevel::Read, AccessLevel::Write] {
            assert_eq!(parse_access_level(access_level_value(level)), level);
            assert_ne!(
                translate("en", access_level_label_key(level)),
                access_level_label_key(level)
            );
        }
        for target in [
            GrantFocusTarget::PrimaryEditor,
            GrantFocusTarget::RetryButton,
            GrantFocusTarget::SaveButton,
            GrantFocusTarget::RevokeOpenButton,
            GrantFocusTarget::RevokeKeepButton,
            GrantFocusTarget::RevokeConfirmButton,
            GrantFocusTarget::OfferButton,
        ] {
            assert!(grant_focus_selector(target).contains(":not([disabled])"));
        }
    }
}
