//! Peer media storage (`/?tab=cluster`, design file 40): local NFS export selection with
//! explicit write opt-in and warning, authenticated remote export catalog discovery, local mount
//! management with state/error hints, interior app library folder hints, high-latency warnings,
//! and media-app safety guidance over direct local `/api/v1/admin/peers/:id/*` routes.

use super::peers::{
    compatibility_guidance, format_rtt, supports_storage_catalog, v2_tone, PeerLinkView,
};
use super::{
    copy_text_to_clipboard, local_fs_browse_path, local_same_origin_get, peer_api_request,
    peer_api_request_with_request_id, peer_exports_path, peer_mounts_path, sanitize_request_id,
    CompletionScope, DialogGate, MutationToken, PeerApiError, PeerErrorAlert,
};
use crate::state::app;
use crate::tabs::l10n::{tt, tt_with, Modal};
use af_web_core::i18n::{translate, translate_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wasm_bindgen_futures::spawn_local;

pub const LOCAL_FS_QUICK_ROOTS: [&str; 5] = ["/srv", "/mnt", "/media", "/data", "/home"];

/// Splits a localized template into `(text, is_mono)` segments so prose stays in the UI font
/// while only interpolated code/path/ID tokens render in `.af-v2-mono`.
pub(super) fn split_template_with_mono(
    template: &str,
    mono_values: &[(&str, &str)],
) -> Vec<(String, bool)> {
    let mut segments = Vec::new();
    let mut rest = template;
    while !rest.is_empty() {
        let mut earliest: Option<(usize, usize, &str)> = None;
        for (key, value) in mono_values {
            let needle = format!("{{{key}}}");
            if let Some(pos) = rest.find(&needle) {
                if earliest.is_none_or(|(best_pos, _, _)| pos < best_pos) {
                    earliest = Some((pos, needle.len(), *value));
                }
            }
        }
        match earliest {
            Some((pos, needle_len, value)) => {
                if pos > 0 {
                    segments.push((rest[..pos].to_string(), false));
                }
                segments.push((value.to_string(), true));
                rest = &rest[pos + needle_len..];
            }
            None => {
                segments.push((rest.to_string(), false));
                break;
            }
        }
    }
    segments
}

/// The element that has focus now. Read it before awaiting a save.
pub(super) fn focused_element() -> Option<web_sys::Element> {
    web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.active_element())
}

/// Whether a finished save may move focus: only while focus is still on `origin` (the control
/// that started it), on `<body>`, or on a detached node. Anywhere else the user has moved on, and
/// stealing focus would redirect their typing.
pub(super) fn save_may_move_focus(origin: Option<&web_sys::Element>) -> bool {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return false;
    };
    let Some(active) = document.active_element() else {
        return true;
    };
    !active.is_connected()
        || origin == Some(&active)
        || document
            .body()
            .is_some_and(|body| active.is_same_node(Some(body.as_ref())))
}

/// Splits a filesystem path into chunks that each end at a `/`, so the rendered value can only
/// wrap after a separator. A leading `/` stays with its first directory.
pub(super) fn path_segments(path: &str) -> Vec<String> {
    let mut segments: Vec<String> = Vec::new();
    for piece in path.split_inclusive('/') {
        match segments.last_mut() {
            Some(last) if last == "/" => last.push_str(piece),
            _ => segments.push(piece.to_string()),
        }
    }
    segments
}

/// Renders a path with a `<wbr>` after each `/`. Text content stays byte-identical to `path`.
pub(super) fn path_with_breaks(path: &str) -> impl IntoView {
    path_segments(path)
        .into_iter()
        .enumerate()
        .map(|(index, segment)| {
            view! {
                {(index > 0).then(|| view! { <wbr /> })}
                <span class="af-cluster-path-seg">{segment}</span>
            }
        })
        .collect_view()
}

pub(super) fn render_template_with_mono(
    template: &str,
    mono_values: &[(&str, &str)],
) -> impl IntoView {
    split_template_with_mono(template, mono_values)
        .into_iter()
        .map(|(text, is_mono)| {
            if is_mono {
                view! { <span class="af-v2-mono">{text}</span> }.into_any()
            } else {
                text.into_any()
            }
        })
        .collect_view()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerExportView {
    pub id: String,
    pub link_id: String,
    pub path: String,
    pub writable: bool,
    pub squash_uid: Option<u32>,
    pub squash_gid: Option<u32>,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerMountView {
    pub id: String,
    pub link_id: String,
    pub remote_path: String,
    pub mount_path: String,
    pub unit_name: String,
    pub writable: bool,
    pub purpose: String,
    pub state: String,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerErrorEnvelope {
    pub code: String,
    pub server: String,
    pub step: String,
    pub message: String,
    pub action: String,
    pub request_id: Option<String>,
}

impl PeerErrorEnvelope {
    pub fn to_peer_api_error(&self) -> PeerApiError {
        self.to_peer_api_error_with_fallback(None)
    }

    pub fn to_peer_api_error_with_fallback(
        &self,
        fallback_request_id: Option<&str>,
    ) -> PeerApiError {
        let non_empty = |text: &str| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let message = non_empty(&self.message).unwrap_or_else(|| "Peer request failed".to_string());
        let request_id = self
            .request_id
            .as_deref()
            .and_then(sanitize_request_id)
            .or_else(|| fallback_request_id.and_then(sanitize_request_id));
        PeerApiError::from_envelope(
            0,
            non_empty(&self.code),
            non_empty(&self.server),
            non_empty(&self.step),
            message,
            non_empty(&self.action),
            request_id,
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerExportListResponse {
    pub exports: Vec<PeerExportView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePeerExportRequest {
    pub path: String,
    pub writable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CreatePeerExportResponse {
    pub export: PeerExportView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletePeerExportRequest {
    pub export_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerMountListResponse {
    pub mounts: Vec<PeerMountView>,
    pub available_exports: Vec<PeerExportView>,
    #[serde(default)]
    pub exports_error: Option<PeerErrorEnvelope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePeerMountRequest {
    pub export_id: String,
    pub writable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CreatePeerMountResponse {
    pub mount: PeerMountView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletePeerMountRequest {
    pub mount_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalFsListing {
    pub current_path: String,
    pub parent_path: Option<String>,
    pub directories: Vec<String>,
}

fn normalize_absolute_dir_segments(raw: &str) -> Result<Vec<&str>, &'static str> {
    if raw.chars().any(char::is_control) {
        return Err("Cluster.validationExportPathInvalid");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') {
        return Err("Cluster.validationExportPathRequired");
    }
    if trimmed.contains('\\') || trimmed.len() > 4096 {
        return Err("Cluster.validationExportPathInvalid");
    }
    let mut segments = Vec::new();
    for part in trimmed.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err("Cluster.validationExportPathInvalid"),
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return Err("Cluster.validationExportPathRequired");
    }
    Ok(segments)
}

/// Validates and normalizes an absolute local directory path strictly below `/`.
pub fn validate_export_path(raw: &str) -> Result<String, &'static str> {
    let segments = normalize_absolute_dir_segments(raw)?;
    Ok(format!("/{}", segments.join("/")))
}

/// Derives the interior library path strictly below a peer mount root (e.g.
/// `/mnt/af-peers/media-2/movies` -> `/mnt/af-peers/media-2/movies/library`).
/// Never returns the mount root itself, `/`, or any path containing traversal or control chars.
pub fn app_library_hint_path(mount_path: &str) -> Option<String> {
    let segments = normalize_absolute_dir_segments(mount_path).ok()?;
    let normalized = format!("/{}", segments.join("/"));
    Some(format!("{normalized}/library"))
}

fn normalize_compare_path(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches('/');
    if trimmed.is_empty() && path.trim().starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn is_export_already_mounted(export: &PeerExportView, mounts: &[PeerMountView]) -> bool {
    let target = normalize_compare_path(&export.path);
    !target.is_empty()
        && mounts
            .iter()
            .any(|mount| normalize_compare_path(&mount.remote_path) == target)
}

pub fn build_create_export_request(
    raw_path: &str,
    writable: bool,
) -> Result<CreatePeerExportRequest, &'static str> {
    let path = validate_export_path(raw_path)?;
    Ok(CreatePeerExportRequest { path, writable })
}

pub fn build_create_mount_request(
    selected_export: Option<&PeerExportView>,
    writable: bool,
    mounts: &[PeerMountView],
) -> Result<CreatePeerMountRequest, &'static str> {
    let export = selected_export
        .filter(|exp| !exp.id.trim().is_empty())
        .ok_or("Cluster.validationMountExportRequired")?;
    if is_export_already_mounted(export, mounts) {
        return Err("Cluster.storageAvailableAlreadyMountedNote");
    }
    // Never request write access unless the remote export explicitly permits writes.
    let effective_writable = writable && export.writable;
    Ok(CreatePeerMountRequest {
        export_id: export.id.clone(),
        writable: effective_writable,
    })
}

pub fn is_peer_high_latency(peer: &PeerLinkView, rtt_warn_ms: f64) -> bool {
    peer.high_latency
        || peer
            .rtt_ms
            .is_some_and(|rtt| rtt.is_finite() && rtt_warn_ms.is_finite() && rtt > rtt_warn_ms)
}

pub fn format_high_latency_banner(
    locale: &str,
    peer: &PeerLinkView,
    rtt_warn_ms: f64,
) -> Option<String> {
    if !is_peer_high_latency(peer, rtt_warn_ms) {
        return None;
    }
    let threshold = format!("{rtt_warn_ms:.0}");
    match peer.rtt_ms {
        Some(rtt) if rtt.is_finite() && rtt >= 0.0 => {
            let formatted = format_rtt(locale, Some(rtt));
            Some(translate_with(
                locale,
                "Cluster.storageHighLatencyBanner",
                &[("rtt", &formatted), ("threshold", &threshold)],
            ))
        }
        _ => Some(translate_with(
            locale,
            "Cluster.storageHighLatencyBannerNoRtt",
            &[("threshold", &threshold)],
        )),
    }
}

pub fn mount_state_presentation(
    mount_state: &str,
    peer_state: &str,
) -> (&'static str, &'static str) {
    let normalized = mount_state.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "mounted" | "active" => ("Cluster.storageMountStateMounted", "success"),
        "stopped_link_down" | "stopped-link-down" | "stopped: link down" | "link_down" => {
            ("Cluster.storageMountStateStoppedLinkDown", "danger")
        }
        "stopped_sentinel" | "stopped-sentinel" | "sentinel_failed" | "stopped_sentinel_failed" => {
            ("Cluster.storageMountStateStoppedSentinel", "danger")
        }
        "stopped" | "unmounted" | "inactive" => {
            if peer_state == "down" {
                ("Cluster.storageMountStateStoppedLinkDown", "danger")
            } else {
                ("Cluster.storageMountStateStopped", "warning")
            }
        }
        "mounting" | "starting" | "pending" => ("Cluster.storageMountStateMounting", "warning"),
        "unmounting" | "stopping" => ("Cluster.storageMountStateStopping", "warning"),
        "error" | "failed" | "degraded" => ("Cluster.storageMountStateError", "danger"),
        _ => ("Cluster.storageMountStateUnknown", "muted"),
    }
}

pub fn mount_state_hint_key(mount_state: &str, peer_state: &str) -> Option<&'static str> {
    let normalized = mount_state.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "mounted" | "active" => Some("Cluster.storageMountHintMounted"),
        "stopped_link_down" | "stopped-link-down" | "stopped: link down" | "link_down" => {
            Some("Cluster.storageMountHintStoppedLinkDown")
        }
        "stopped_sentinel" | "stopped-sentinel" | "sentinel_failed" | "stopped_sentinel_failed" => {
            Some("Cluster.storageMountHintStoppedSentinel")
        }
        "stopped" | "unmounted" | "inactive" => {
            if peer_state == "down" {
                Some("Cluster.storageMountHintStoppedLinkDown")
            } else {
                Some("Cluster.storageMountHintStopped")
            }
        }
        "error" | "failed" | "degraded" => Some("Cluster.storageMountHintError"),
        _ => None,
    }
}

pub fn mount_purpose_label_key(purpose: &str) -> Option<&'static str> {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "media" => Some("Cluster.storageMountPurposeMedia"),
        "transcode" => Some("Cluster.storageMountPurposeTranscode"),
        _ => None,
    }
}

pub fn initial_browser_path(draft_path: &str) -> String {
    validate_export_path(draft_path).unwrap_or_else(|_| LOCAL_FS_QUICK_ROOTS[0].to_string())
}

pub fn join_local_child_dir(current_path: &str, child_name: &str) -> Result<String, &'static str> {
    let name = child_name.trim();
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err("Cluster.validationExportPathInvalid");
    }
    let base = current_path.trim().trim_end_matches('/');
    let combined = if base.is_empty() {
        format!("/{name}")
    } else {
        format!("{base}/{name}")
    };
    validate_export_path(&combined)
}

pub fn parse_local_fs_listing(requested_path: &str, value: &Value) -> LocalFsListing {
    let current_path = value
        .get("current_path")
        .and_then(Value::as_str)
        .and_then(|raw| validate_export_path(raw).ok())
        .or_else(|| validate_export_path(requested_path).ok())
        .unwrap_or_else(|| LOCAL_FS_QUICK_ROOTS[0].to_string());

    let parent_path = value
        .get("parent_path")
        .and_then(Value::as_str)
        .and_then(|raw| validate_export_path(raw).ok())
        .filter(|parent| parent != &current_path);

    let mut directories: Vec<String> =
        if let Some(dirs) = value.get("directories").and_then(Value::as_array) {
            dirs.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|name| {
                    !name.is_empty()
                        && !matches!(*name, "." | "..")
                        && !name.contains(['/', '\\'])
                        && !name.chars().any(char::is_control)
                })
                .map(str::to_string)
                .collect()
        } else {
            value
                .get("entries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|entry| entry["is_dir"] == true || entry["isDir"] == true)
                .filter_map(|entry| entry.get("name").and_then(Value::as_str))
                .map(str::trim)
                .filter(|name| {
                    !name.is_empty()
                        && !matches!(*name, "." | "..")
                        && !name.contains(['/', '\\'])
                        && !name.chars().any(char::is_control)
                })
                .map(str::to_string)
                .collect()
        };
    directories.sort();
    directories.dedup();

    LocalFsListing {
        current_path,
        parent_path,
        directories,
    }
}

fn dom_safe_id(raw: &str) -> String {
    raw.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

/// Pure form & loaded-storage state machine for [`StorageManagerModal`].
/// Preserves export/mount drafts across typed backend errors, keeps writes opt-in by default,
/// and preserves local mount management even when remote export discovery fails.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageModalState {
    pub exports: Vec<PeerExportView>,
    pub mounts: Vec<PeerMountView>,
    pub available_exports: Vec<PeerExportView>,
    pub catalog_error: Option<PeerApiError>,
    pub export_path: String,
    pub export_writable: bool,
    pub selected_export_id: String,
    pub mount_writable: bool,
    pub confirm_remove_export_id: Option<String>,
    pub confirm_remove_mount_id: Option<String>,
}

impl StorageModalState {
    pub fn apply_exports_loaded(&mut self, exports: Vec<PeerExportView>) {
        if let Some(pending) = self.confirm_remove_export_id.as_deref() {
            if !exports.iter().any(|exp| exp.id == pending) {
                self.confirm_remove_export_id = None;
            }
        }
        self.exports = exports;
    }

    pub fn apply_mounts_loaded(&mut self, resp: PeerMountListResponse) {
        self.apply_mounts_loaded_with_request_id(resp, None);
    }

    pub fn apply_mounts_loaded_with_request_id(
        &mut self,
        resp: PeerMountListResponse,
        header_request_id: Option<&str>,
    ) {
        self.mounts = resp.mounts;
        self.available_exports = resp.available_exports;
        self.catalog_error = resp
            .exports_error
            .as_ref()
            .map(|env| env.to_peer_api_error_with_fallback(header_request_id));
        if let Some(pending) = self.confirm_remove_mount_id.as_deref() {
            if !self.mounts.iter().any(|mount| mount.id == pending) {
                self.confirm_remove_mount_id = None;
            }
        }
        self.reconcile_selected_export();
    }

    fn reconcile_selected_export(&mut self) {
        let existing_valid = self
            .available_exports
            .iter()
            .find(|exp| exp.id == self.selected_export_id)
            .cloned();
        match existing_valid {
            Some(exp) if !is_export_already_mounted(&exp, &self.mounts) => {
                if !exp.writable {
                    self.mount_writable = false;
                }
            }
            _ => {
                let next = self
                    .available_exports
                    .iter()
                    .find(|exp| !is_export_already_mounted(exp, &self.mounts))
                    .or_else(|| self.available_exports.first())
                    .cloned();
                self.selected_export_id =
                    next.as_ref().map(|exp| exp.id.clone()).unwrap_or_default();
                self.mount_writable = false;
            }
        }
    }

    pub fn select_remote_export(&mut self, export_id: String) {
        if self.selected_export_id != export_id {
            self.selected_export_id = export_id;
            // Require explicit write opt-in per chosen remote export.
            self.mount_writable = false;
        }
    }

    pub fn selected_remote_export(&self) -> Option<&PeerExportView> {
        self.available_exports
            .iter()
            .find(|exp| exp.id == self.selected_export_id)
    }

    pub fn apply_export_created(&mut self, export: PeerExportView) {
        if let Some(slot) = self.exports.iter_mut().find(|item| item.id == export.id) {
            *slot = export;
        } else {
            self.exports.push(export);
        }
        self.export_path.clear();
        self.export_writable = false;
    }

    pub fn apply_export_removed(&mut self, export_id: &str) {
        self.exports.retain(|item| item.id != export_id);
        if self.confirm_remove_export_id.as_deref() == Some(export_id) {
            self.confirm_remove_export_id = None;
        }
    }

    pub fn apply_mount_created(&mut self, mount: PeerMountView) {
        if let Some(slot) = self.mounts.iter_mut().find(|item| item.id == mount.id) {
            *slot = mount;
        } else {
            self.mounts.push(mount);
        }
        self.mount_writable = false;
        self.reconcile_selected_export();
    }

    pub fn apply_mount_removed(&mut self, mount_id: &str) {
        self.mounts.retain(|item| item.id != mount_id);
        if self.confirm_remove_mount_id.as_deref() == Some(mount_id) {
            self.confirm_remove_mount_id = None;
        }
        self.reconcile_selected_export();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SectionLoadState {
    Idle,
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StorageAction {
    CreateExport,
    RemoveExport(String),
    CreateMount,
    RemoveMount(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StorageNotice {
    ExportCreated { path: String, peer_name: String },
    ExportRemoved { path: String, peer_name: String },
    MountCreated { path: String, peer_name: String },
    MountRemoved { path: String, peer_name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StorageFocusTarget {
    ExportPathInput,
    ExportRemoveKeep(String),
    ExportRemoveOpen(String),
    MountSubmit,
    MountRemoveKeep(String),
    MountRemoveOpen(String),
}

fn storage_focus_selector(target: &StorageFocusTarget) -> String {
    match target {
        StorageFocusTarget::ExportPathInput => {
            "#cluster-storage-export-path:not([disabled])".into()
        }
        StorageFocusTarget::ExportRemoveKeep(id) => {
            format!(
                "#cluster-storage-export-keep-{}:not([disabled])",
                dom_safe_id(id)
            )
        }
        StorageFocusTarget::ExportRemoveOpen(id) => {
            format!(
                "#cluster-storage-export-remove-{}:not([disabled])",
                dom_safe_id(id)
            )
        }
        StorageFocusTarget::MountSubmit => "#cluster-storage-mount-submit:not([disabled])".into(),
        StorageFocusTarget::MountRemoveKeep(id) => {
            format!(
                "#cluster-storage-mount-keep-{}:not([disabled])",
                dom_safe_id(id)
            )
        }
        StorageFocusTarget::MountRemoveOpen(id) => {
            format!(
                "#cluster-storage-mount-remove-{}:not([disabled])",
                dom_safe_id(id)
            )
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn try_focus_storage_control(body: &web_sys::Element, selector: &str) -> bool {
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
struct StorageModalFocus {
    body_ref: NodeRef<leptos::html::Div>,
    timer: StoredValue<Option<gloo_timers::callback::Timeout>, LocalStorage>,
    open: RwSignal<bool>,
    target: RwSignal<Option<PeerLinkView>>,
    gate: DialogGate,
    session_epoch: RwSignal<u64>,
}

impl StorageModalFocus {
    fn clear(self) {
        self.timer.set_value(None);
    }

    #[cfg(target_arch = "wasm32")]
    fn schedule(self, token: MutationToken, peer_id: String, focus_target: StorageFocusTarget) {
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
        let selector = storage_focus_selector(&focus_target);
        if let Some(body) = self.body_ref.get_untracked() {
            if try_focus_storage_control(&body, &selector) {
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
                if !try_focus_storage_control(&body, &selector)
                    && matches!(focus_target, StorageFocusTarget::ExportPathInput)
                {
                    let _ = try_focus_storage_control(&body, "#cluster-storage-close");
                }
            }
        });
        self.timer.set_value(Some(timer));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn schedule(self, token: MutationToken, peer_id: String, focus_target: StorageFocusTarget) {
        let _ = (
            self.body_ref,
            self.timer,
            self.open,
            self.target,
            self.gate,
            self.session_epoch,
            token,
            peer_id,
            storage_focus_selector(&focus_target),
        );
    }
}

/// Canonical mount-health bucket shared by peer cards ([`PeerRowStorageSummary`])
/// and the Cluster summary strip (`compute_storage_strip_summary`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MountHealth {
    /// Mount is actively mounted on a reachable (non-down) peer.
    Healthy,
    /// Mount is transitioning (mounting/stopping), stopped while link is up, or unknown.
    Warning,
    /// Mount is failed, errored, sentinel-stopped, or its peer link is down.
    Error,
}

impl MountHealth {
    pub(crate) fn is_healthy(self) -> bool {
        matches!(self, Self::Healthy)
    }
}

/// Single source of truth for classifying a peer mount's health from
/// [`mount_state_presentation`] and the peer's link state.
pub(crate) fn classify_mount_health(mount_state: &str, peer_state: &str) -> MountHealth {
    let (_, tone) = mount_state_presentation(mount_state, peer_state);
    match tone {
        "danger" => MountHealth::Error,
        "success" if peer_state == "down" => MountHealth::Error,
        "success" => MountHealth::Healthy,
        _ => MountHealth::Warning,
    }
}

/// Returns the compact status dot tone for a peer's storage summary cell (`None` when empty).
pub fn compact_storage_tone(peer: &PeerLinkView, rtt_warn_ms: f64) -> Option<&'static str> {
    if peer.exports.is_empty() && peer.mounts.is_empty() {
        return None;
    }
    if peer
        .mounts
        .iter()
        .any(|m| classify_mount_health(&m.state, &peer.state) == MountHealth::Error)
    {
        return Some("bad");
    }
    if peer
        .mounts
        .iter()
        .any(|m| classify_mount_health(&m.state, &peer.state) == MountHealth::Warning)
        || is_peer_high_latency(peer, rtt_warn_ms)
    {
        return Some("warn");
    }
    Some("ok")
}

/// Formats a localized export count (`"0 exports"`, `"1 export"`, `"3 exports"`).
pub(crate) fn format_storage_export_count(locale: &str, count: usize) -> String {
    if count == 1 {
        translate(locale, "Cluster.storageExportCountOne")
    } else {
        let count_str = count.to_string();
        translate_with(
            locale,
            "Cluster.storageExportCountMany",
            &[("count", &count_str)],
        )
    }
}

/// Formats a localized mount count (`"0 mounts"`, `"1 mount"`, `"2 mounts"`).
pub(crate) fn format_storage_mount_count(locale: &str, count: usize) -> String {
    if count == 1 {
        translate(locale, "Cluster.storageMountCountOne")
    } else {
        let count_str = count.to_string();
        translate_with(
            locale,
            "Cluster.storageMountCountMany",
            &[("count", &count_str)],
        )
    }
}

/// Formats the compact peer-card storage cell text (e.g. `"1 export · 1 mount"` or `"None shared"`).
pub fn format_compact_storage_summary(locale: &str, exports: usize, mounts: usize) -> String {
    if exports == 0 && mounts == 0 {
        return translate(locale, "Cluster.storageSummaryNone");
    }
    let mut parts = Vec::with_capacity(2);
    if exports > 0 {
        parts.push(format_storage_export_count(locale, exports));
    }
    if mounts > 0 {
        parts.push(format_storage_mount_count(locale, mounts));
    }
    parts.join(" · ")
}

/// Returns a short non-color status label appended to the compact storage cell whenever the peer
/// has errored/degraded mounts or high latency (WCAG 1.4.1).
pub fn compact_storage_status_suffix(
    locale: &str,
    peer: &PeerLinkView,
    rtt_warn_ms: f64,
) -> Option<String> {
    if peer.exports.is_empty() && peer.mounts.is_empty() {
        return None;
    }
    let error_count = peer
        .mounts
        .iter()
        .filter(|m| classify_mount_health(&m.state, &peer.state) == MountHealth::Error)
        .count();
    if error_count > 0 {
        return Some(translate(locale, "Cluster.storageCompactError"));
    }
    let warning_count = peer
        .mounts
        .iter()
        .filter(|m| classify_mount_health(&m.state, &peer.state) == MountHealth::Warning)
        .count();
    if warning_count > 0 {
        let count_str = warning_count.to_string();
        return Some(translate_with(
            locale,
            "Cluster.storageCompactDegraded",
            &[("count", &count_str)],
        ));
    }
    if is_peer_high_latency(peer, rtt_warn_ms) {
        return Some(translate(locale, "Cluster.storageCompactHighLatency"));
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PeerStorageProjection {
    peer_id: String,
    peer_state: String,
    mounts: Vec<PeerMountView>,
    exports: Vec<PeerExportView>,
}

/// Live storage summary rendered on each peer card.
/// - When `compact = true`: renders a single-line fact value (e.g. `"1 export · 1 mount"` + dot,
///   appending a short status suffix when warn/bad, or muted `"None shared"`) for the peer card's
///   Storage fact cell, omitting `data-testid`.
/// - When `compact = false` (default): renders the full live mount/export summary inside
///   "Access and peer details" with `data-testid="peer-storage-summary-{id}"`.
#[component]
pub fn PeerRowStorageSummary(
    peer: Memo<Option<PeerLinkView>>,
    rtt_warn_ms: Signal<f64>,
    #[prop(optional)] compact: bool,
) -> impl IntoView {
    let context = app();
    if compact {
        return view! {
            {move || {
                let current = peer.get()?;
                let locale = crate::tabs::l10n::locale(context);
                let threshold = rtt_warn_ms.get();
                let mut text = format_compact_storage_summary(
                    &locale,
                    current.exports.len(),
                    current.mounts.len(),
                );
                if let Some(status) = compact_storage_status_suffix(&locale, &current, threshold) {
                    text.push_str(" · ");
                    text.push_str(&status);
                }
                Some(match compact_storage_tone(&current, threshold) {
                    Some(tone) => {
                        let text_title = text.clone();
                        view! {
                            <span
                                class="af-cluster-storage-fact"
                                data-tone=tone
                                title=text_title
                            >
                                <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                <span>{text}</span>
                            </span>
                        }
                        .into_any()
                    }
                    None => view! {
                        <span class="af-cluster-faint">{text}</span>
                    }
                    .into_any(),
                })
            }}
        }
        .into_any();
    }

    // Decouple storage lists from volatile `rtt_ms` polls so 10 s RTT ticks never re-diff mounts
    // or exports (or rebind focus on "Copy library path" buttons).
    let storage_proj = Memo::new(move |_| {
        peer.with(|p| {
            p.as_ref().map(|cur| PeerStorageProjection {
                peer_id: cur.id.clone(),
                peer_state: cur.state.clone(),
                mounts: cur.mounts.clone(),
                exports: cur.exports.clone(),
            })
        })
    });

    let has_storage = Memo::new(move |_| {
        storage_proj.with(|p| {
            p.as_ref()
                .is_some_and(|s| !s.exports.is_empty() || !s.mounts.is_empty())
        })
    });

    let latency_banner = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        let threshold = rtt_warn_ms.get();
        peer.with(|p| {
            p.as_ref()
                .and_then(|cur| format_high_latency_banner(&locale, cur, threshold))
        })
    });

    let mount_ids = Memo::new(move |_| {
        storage_proj.with(|p| {
            p.as_ref()
                .map(|s| s.mounts.iter().map(|m| m.id.clone()).collect::<Vec<_>>())
                .unwrap_or_default()
        })
    });

    let export_ids = Memo::new(move |_| {
        storage_proj.with(|p| {
            p.as_ref()
                .map(|s| s.exports.iter().map(|e| e.id.clone()).collect::<Vec<_>>())
                .unwrap_or_default()
        })
    });

    view! {
        <Show when=move || has_storage.get()>
            <div
                data-testid=move || {
                    storage_proj.with(|p| {
                        p.as_ref()
                            .map(|s| format!("peer-storage-summary-{}", s.peer_id))
                            .unwrap_or_default()
                    })
                }
                class="af-cluster-storage-detail"
            >
                <div class="af-cluster-storage-detail-head">
                    <h4 class="af-cluster-storage-detail-title">
                        {move || tt(context, "Cluster.storageRowHeading")}
                    </h4>
                    <span class="af-cluster-submeta af-cluster-tabular">
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            storage_proj.with(|p| {
                                let (exports_len, mounts_len) = p
                                    .as_ref()
                                    .map(|s| (s.exports.len(), s.mounts.len()))
                                    .unwrap_or((0, 0));
                                let exports_count = exports_len.to_string();
                                let mounts_count = mounts_len.to_string();
                                translate_with(
                                    &locale,
                                    "Cluster.storageSummaryBadge",
                                    &[("exports", &exports_count), ("mounts", &mounts_count)],
                                )
                            })
                        }}
                    </span>
                </div>

                {move || {
                    latency_banner.get().map(|warning| {
                        view! {
                            <div
                                role="status"
                                data-testid="peer-storage-latency-warning"
                                class="af-v2-callout"
                                data-tone="warn"
                            >
                                <Icon name=IconName::TriangleAlert />
                                <p class="af-v2-callout-body">{warning}</p>
                            </div>
                        }
                    })
                }}

                <Show when=move || !mount_ids.with(Vec::is_empty)>
                    <ul class="af-cluster-storage-mounts af-cluster-list" role="list">
                        <For
                            each=move || mount_ids.get()
                            key=|id| id.clone()
                            children=move |mount_id| {
                                view! {
                                    <PeerRowMountItem
                                        mount_id=mount_id
                                        storage_proj=storage_proj
                                    />
                                }
                            }
                        />
                    </ul>
                </Show>

                <Show when=move || !export_ids.with(Vec::is_empty)>
                    <div class="af-cluster-exports-block">
                        <span class="af-v2-fact-label af-cluster-exports-label">
                            {move || tt(context, "Cluster.detailExports")}
                        </span>
                        <ul class="af-cluster-exports-inline" role="list">
                            <For
                                each=move || export_ids.get()
                                key=|id| id.clone()
                                children=move |export_id| {
                                    view! {
                                        <PeerRowExportItem
                                            export_id=export_id
                                            storage_proj=storage_proj
                                        />
                                    }
                                }
                            />
                        </ul>
                    </div>
                </Show>
            </div>
        </Show>
    }
    .into_any()
}

#[component]
fn PeerRowMountItem(
    mount_id: String,
    storage_proj: Memo<Option<PeerStorageProjection>>,
) -> impl IntoView {
    let context = app();
    let mount_id_store = StoredValue::new(mount_id);

    let mount_entry = Memo::new(move |_| {
        mount_id_store.with_value(|id| {
            storage_proj.with(|proj| {
                let s = proj.as_ref()?;
                let mount = s.mounts.iter().find(|m| m.id == *id)?.clone();
                Some((mount, s.peer_state.clone()))
            })
        })
    });

    let library_path_memo = Memo::new(move |_| {
        mount_entry.with(|entry| {
            let (mount, _) = entry.as_ref()?;
            app_library_hint_path(&mount.mount_path)
        })
    });

    let remote_path_memo = Memo::new(move |_| {
        mount_entry.with(|entry| {
            entry
                .as_ref()
                .map(|(mount, _)| mount.remote_path.clone())
                .unwrap_or_default()
        })
    });

    view! {
        <li class="af-cluster-storage-item">
            <div class="af-cluster-storage-item-head">
                <span class="af-v2-mono af-cluster-break">
                    {move || path_with_breaks(&remote_path_memo.get())}
                </span>
                <div class="af-cluster-badge-row">
                    {move || {
                        let (state_key, state_tone, mode_key) = mount_entry.with(|entry| {
                            entry
                                .as_ref()
                                .map(|(mount, peer_state)| {
                                    let (sk, st) =
                                        mount_state_presentation(&mount.state, peer_state);
                                    let mk = if mount.writable {
                                        "Cluster.storageExportModeReadWrite"
                                    } else {
                                        "Cluster.storageExportModeReadOnly"
                                    };
                                    (sk, v2_tone(st), mk)
                                })
                                .unwrap_or((
                                    "Cluster.storageMountStateUnknown",
                                    "idle",
                                    "Cluster.storageExportModeReadOnly",
                                ))
                        });
                        view! {
                            <span
                                class="af-v2-status"
                                data-tone=state_tone
                            >
                                <span
                                    class="af-v2-dot"
                                    data-tone=state_tone
                                    aria-hidden="true"
                                ></span>
                                {move || tt(context, state_key)}
                            </span>
                            <span class="af-v2-chip af-cluster-chip-inline">
                                {move || tt(context, mode_key)}
                            </span>
                        }
                    }}
                </div>
            </div>
            <Show
                when=move || library_path_memo.with(Option::is_some)
                fallback=move || {
                    view! {
                        <p class="af-cluster-submeta">
                            {move || tt(context, "Cluster.storageMountLibraryPathUnavailable")}
                        </p>
                    }
                }
            >
                <div class="af-cluster-lib-row">
                    <div class="af-cluster-lib-copy">
                        <span class="af-cluster-muted">
                            {move || tt(context, "Cluster.storageMountLibraryPathLabel")}
                        </span>
                        ": "
                        <code
                            data-testid="peer-mount-library-path"
                            class="af-v2-mono af-cluster-lib-path"
                        >
                            {move || path_with_breaks(&library_path_memo.get().unwrap_or_default())}
                        </code>
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        aria-label=move || {
                            let remote = remote_path_memo.get();
                            tt_with(
                                context,
                                "Cluster.storageCopyLibraryPathAria",
                                &[("path", &remote)],
                            )
                        }
                        on:click=move |_| {
                            if let Some(copy_value) = library_path_memo.get_untracked() {
                                copy_text_to_clipboard(context, copy_value);
                            }
                        }
                    >
                        <Icon name=IconName::Copy />
                        <span>{move || tt(context, "Cluster.storageCopyLibraryPathAction")}</span>
                    </button>
                </div>
            </Show>
            {move || {
                let err_msg = mount_entry.with(|entry| {
                    let (mount, _) = entry.as_ref()?;
                    mount
                        .last_error
                        .clone()
                        .filter(|msg| !msg.trim().is_empty())
                })?;
                Some(view! {
                    <div
                        role="status"
                        class="af-v2-callout af-cluster-worker-callout"
                        data-tone="bad"
                    >
                        <Icon name=IconName::CircleAlert />
                        <p class="af-v2-callout-body">
                            <strong>
                                {move || tt(context, "Cluster.lastErrorLabel")}
                            </strong>
                            ": "
                            {err_msg}
                        </p>
                    </div>
                })
            }}
        </li>
    }
}

#[component]
fn PeerRowExportItem(
    export_id: String,
    storage_proj: Memo<Option<PeerStorageProjection>>,
) -> impl IntoView {
    let context = app();
    let export_id_store = StoredValue::new(export_id);

    let export_entry = Memo::new(move |_| {
        export_id_store.with_value(|id| {
            storage_proj.with(|proj| {
                let s = proj.as_ref()?;
                s.exports.iter().find(|e| e.id == *id).cloned()
            })
        })
    });

    view! {
        <li class="af-cluster-export-pill">
            <span class="af-v2-mono af-cluster-break">
                {move || {
                    export_entry.with(|e| {
                        path_with_breaks(e.as_ref().map(|exp| exp.path.as_str()).unwrap_or_default())
                    })
                }}
            </span>
            <span class="af-v2-chip af-cluster-chip-inline">
                {move || {
                    let mode_key = export_entry.with(|e| {
                        if e.as_ref().is_some_and(|exp| exp.writable) {
                            "Cluster.storageExportModeReadWrite"
                        } else {
                            "Cluster.storageExportModeReadOnly"
                        }
                    });
                    tt(context, mode_key)
                }}
            </span>
        </li>
    }
}

/// The exports and mounts entries of [`super::peers::PeerDetailsDrawer`]'s definition list.
/// Reuses the peer card's sunken mount box: each path sits alone in mono on its own line, states
/// are chips, and only interior library paths (never bare mount roots) are shown.
#[component]
pub fn PeerDrawerStorage(peer: PeerLinkView) -> impl IntoView {
    let context = app();
    let peer_state = peer.state;
    let exports = peer.exports;
    let mounts = peer.mounts;
    let none_value = move || {
        view! {
            <span class="af-cluster-muted">{move || tt(context, "Cluster.detailStorageNone")}</span>
        }
    };

    view! {
        <div class="af-cluster-drawer-storage">
            <dt class="af-v2-fact-label">{move || tt(context, "Cluster.detailExports")}</dt>
            <dd>
                {if exports.is_empty() {
                    none_value().into_any()
                } else {
                    view! {
                        <ul class="af-cluster-storage-mounts af-cluster-list" role="list">
                            {exports
                                .into_iter()
                                .map(|export| {
                                    let mode_key = if export.writable {
                                        "Cluster.storageExportModeReadWrite"
                                    } else {
                                        "Cluster.storageExportModeReadOnly"
                                    };
                                    view! {
                                        <li class="af-cluster-storage-item">
                                            <code class="af-v2-mono af-cluster-drawer-path">
                                                {path_with_breaks(&export.path)}
                                            </code>
                                            <div class="af-cluster-badge-row">
                                                <span class="af-v2-chip af-cluster-chip-inline">
                                                    {move || tt(context, mode_key)}
                                                </span>
                                            </div>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    }
                    .into_any()
                }}
            </dd>
        </div>
        <div class="af-cluster-drawer-storage">
            <dt class="af-v2-fact-label">{move || tt(context, "Cluster.detailMounts")}</dt>
            <dd>
                {if mounts.is_empty() {
                    none_value().into_any()
                } else {
                    view! {
                        <ul class="af-cluster-storage-mounts af-cluster-list" role="list">
                            {mounts
                                .into_iter()
                                .map(|mount| {
                                    let (state_key, state_tone) =
                                        mount_state_presentation(&mount.state, &peer_state);
                                    let state_v2_tone = v2_tone(state_tone);
                                    let mode_key = if mount.writable {
                                        "Cluster.storageExportModeReadWrite"
                                    } else {
                                        "Cluster.storageExportModeReadOnly"
                                    };
                                    let library_path = app_library_hint_path(&mount.mount_path);
                                    view! {
                                        <li class="af-cluster-storage-item">
                                            <code class="af-v2-mono af-cluster-drawer-path">
                                                {path_with_breaks(&mount.remote_path)}
                                            </code>
                                            <div class="af-cluster-badge-row">
                                                <span class="af-v2-status" data-tone=state_v2_tone>
                                                    <span
                                                        class="af-v2-dot"
                                                        data-tone=state_v2_tone
                                                        aria-hidden="true"
                                                    ></span>
                                                    {move || tt(context, state_key)}
                                                </span>
                                                <span class="af-v2-chip af-cluster-chip-inline">
                                                    {move || tt(context, mode_key)}
                                                </span>
                                            </div>
                                            {library_path
                                                .map(|lib_path| {
                                                    view! {
                                                        <div class="af-cluster-mount-lib">
                                                            <span class="af-v2-fact-label af-cluster-mount-lib-label">
                                                                {move || tt(context, "Cluster.storageMountLibraryPathLabel")}
                                                            </span>
                                                            <code class="af-v2-mono af-cluster-drawer-path">
                                                                {path_with_breaks(&lib_path)}
                                                            </code>
                                                        </div>
                                                    }
                                                })}
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    }
                    .into_any()
                }}
            </dd>
        </div>
    }
}

#[component]
pub fn StorageManagerModal(
    open: RwSignal<bool>,
    target: RwSignal<Option<PeerLinkView>>,
    rtt_warn_ms: Signal<f64>,
    on_refresh: Callback<()>,
) -> impl IntoView {
    let context = app();
    let exports_load_state = RwSignal::new(SectionLoadState::Idle);
    let mounts_load_state = RwSignal::new(SectionLoadState::Idle);
    let exports_load_error = RwSignal::new(None::<PeerApiError>);
    let mounts_load_error = RwSignal::new(None::<PeerApiError>);
    let mutation_error = RwSignal::new(None::<PeerApiError>);
    let status_notice = RwSignal::new(None::<StorageNotice>);
    let active_action = RwSignal::new(None::<StorageAction>);
    let state = RwSignal::new(StorageModalState::default());

    let exports_fetch_ticket = RwSignal::new(0u64);
    let mounts_fetch_ticket = RwSignal::new(0u64);

    // Inline local folder browser state (strictly local `/api/v1/auth/fs`).
    let browser_open = RwSignal::new(false);
    let browser_loading = RwSignal::new(false);
    let browser_error = RwSignal::new(None::<PeerApiError>);
    let browser_listing = RwSignal::new(None::<LocalFsListing>);
    let browser_ticket = RwSignal::new(0u64);

    let gate = DialogGate::new();
    let body_ref = NodeRef::<leptos::html::Div>::new();
    let focus = StorageModalFocus {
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

    let fetch_exports = move |peer_id: String, token: MutationToken| {
        if !context.is_admin_untracked() {
            return;
        }
        exports_fetch_ticket.update(|t| *t = t.wrapping_add(1));
        let ticket = exports_fetch_ticket.get_untracked();
        exports_load_error.set(None);
        exports_load_state.set(SectionLoadState::Loading);
        let path = peer_exports_path(&peer_id);
        spawn_local(async move {
            let result = peer_api_request::<PeerExportListResponse>(&path, "GET", None).await;
            match gate.classify(context.session_epoch, open, token, || {
                target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            }) {
                CompletionScope::ExpiredSession | CompletionScope::StaleDialog => return,
                CompletionScope::CurrentDialog => {}
            }
            if exports_fetch_ticket.try_get_untracked() != Some(ticket) {
                return;
            }
            match result {
                Ok(resp) => {
                    state.update(|s| s.apply_exports_loaded(resp.exports));
                    exports_load_error.set(None);
                    exports_load_state.set(SectionLoadState::Ready);
                }
                Err(api_err) => {
                    exports_load_error.set(Some(api_err));
                    exports_load_state.set(SectionLoadState::Failed);
                }
            }
        });
    };

    let fetch_mounts = move |peer_id: String, token: MutationToken| {
        if !context.is_admin_untracked() {
            return;
        }
        mounts_fetch_ticket.update(|t| *t = t.wrapping_add(1));
        let ticket = mounts_fetch_ticket.get_untracked();
        mounts_load_error.set(None);
        mounts_load_state.set(SectionLoadState::Loading);
        let path = peer_mounts_path(&peer_id);
        spawn_local(async move {
            let result =
                peer_api_request_with_request_id::<PeerMountListResponse>(&path, "GET", None).await;
            match gate.classify(context.session_epoch, open, token, || {
                target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            }) {
                CompletionScope::ExpiredSession | CompletionScope::StaleDialog => return,
                CompletionScope::CurrentDialog => {}
            }
            if mounts_fetch_ticket.try_get_untracked() != Some(ticket) {
                return;
            }
            match result {
                Ok((resp, header_request_id)) => {
                    state.update(|s| {
                        s.apply_mounts_loaded_with_request_id(resp, header_request_id.as_deref())
                    });
                    mounts_load_error.set(None);
                    mounts_load_state.set(SectionLoadState::Ready);
                }
                Err(api_err) => {
                    mounts_load_error.set(Some(api_err));
                    mounts_load_state.set(SectionLoadState::Failed);
                }
            }
        });
    };

    let fetch_local_dir = move |dir_path: String| {
        if !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let peer_id = peer.id;
        let token = gate.current_token(context.session_epoch);
        browser_ticket.update(|t| *t = t.wrapping_add(1));
        let ticket = browser_ticket.get_untracked();
        browser_loading.set(true);
        browser_error.set(None);
        let url = local_fs_browse_path(&dir_path);
        spawn_local(async move {
            let result = local_same_origin_get::<Value>(&url).await;
            match gate.classify(context.session_epoch, open, token, || {
                target
                    .try_with_untracked(|cur| cur.as_ref().is_some_and(|p| p.id == peer_id))
                    .unwrap_or(false)
            }) {
                CompletionScope::ExpiredSession | CompletionScope::StaleDialog => return,
                CompletionScope::CurrentDialog => {}
            }
            if browser_ticket.try_get_untracked() != Some(ticket) {
                return;
            }
            browser_loading.set(false);
            match result {
                Ok(val) => {
                    let listing = parse_local_fs_listing(&dir_path, &val);
                    browser_listing.set(Some(listing));
                    browser_error.set(None);
                }
                Err(err) => {
                    browser_error.set(Some(err));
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
        exports_fetch_ticket.update(|t| *t = t.wrapping_add(1));
        mounts_fetch_ticket.update(|t| *t = t.wrapping_add(1));
        browser_ticket.update(|t| *t = t.wrapping_add(1));
        exports_load_error.set(None);
        mounts_load_error.set(None);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(None);
        browser_open.set(false);
        browser_loading.set(false);
        browser_error.set(None);
        browser_listing.set(None);
        state.set(StorageModalState::default());

        if let (true, Some(peer_id)) = (is_open, target_id) {
            // Seed initial rows from the live PeersSnapshot so stored items remain immediately
            // visible while the fresh GET requests complete.
            if let Some(peer) = target.get_untracked() {
                state.update(|s| {
                    s.exports = peer.exports;
                    s.mounts = peer.mounts;
                });
            }
            let token = gate.current_token(context.session_epoch);
            fetch_exports(peer_id.clone(), token);
            fetch_mounts(peer_id.clone(), token);
            focus.schedule(token, peer_id, StorageFocusTarget::ExportPathInput);
        } else {
            exports_load_state.set(SectionLoadState::Idle);
            mounts_load_state.set(SectionLoadState::Idle);
        }
    });

    let retry_exports = move || {
        if !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let token = gate.current_token(context.session_epoch);
        fetch_exports(peer.id, token);
    };

    let retry_mounts = move || {
        if !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let token = gate.current_token(context.session_epoch);
        fetch_mounts(peer.id, token);
    };

    let refresh_all = move || {
        if !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let token = gate.current_token(context.session_epoch);
        fetch_exports(peer.id.clone(), token);
        fetch_mounts(peer.id, token);
    };

    let submit_create_export = move || {
        if gate.is_busy_untracked() || !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        if !supports_storage_catalog(&peer) {
            return;
        }
        let snapshot = state.get_untracked();
        let req = match build_create_export_request(&snapshot.export_path, snapshot.export_writable)
        {
            Ok(req) => req,
            Err(key) => {
                status_notice.set(None);
                mutation_error.set(Some(PeerApiError::client(tt(context, key))));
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
        let path = peer_exports_path(&peer.id);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(Some(StorageAction::CreateExport));
        let origin = focused_element();
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result =
                peer_api_request::<CreatePeerExportResponse>(&path, "POST", Some(&body)).await;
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
                Ok(resp) => {
                    let created_path = resp.export.path.clone();
                    exports_fetch_ticket.update(|t| *t = t.wrapping_add(1));
                    state.update(|s| s.apply_export_created(resp.export));
                    exports_load_state.set(SectionLoadState::Ready);
                    exports_load_error.set(None);
                    browser_open.set(false);
                    status_notice.set(Some(StorageNotice::ExportCreated {
                        path: created_path.clone(),
                        peer_name: peer_name.clone(),
                    }));
                    on_refresh.run(());
                    context.toast_with(
                        "Cluster.storageExportCreatedToast",
                        &[("path", &created_path), ("peer", &peer_name)],
                        false,
                    );
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, StorageFocusTarget::ExportPathInput);
                    }
                }
                Err(api_err) => {
                    mutation_error.set(Some(api_err));
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, StorageFocusTarget::ExportPathInput);
                    }
                }
            }
        });
    };

    let confirm_remove_export = move |export_id: String, export_path: String| {
        if gate.is_busy_untracked() || !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let req = DeletePeerExportRequest {
            export_id: export_id.clone(),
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
        let path = peer_exports_path(&peer.id);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(Some(StorageAction::RemoveExport(export_id.clone())));
        let origin = focused_element();
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result = peer_api_request::<Value>(&path, "DELETE", Some(&body)).await;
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
                Ok(_) => {
                    exports_fetch_ticket.update(|t| *t = t.wrapping_add(1));
                    state.update(|s| s.apply_export_removed(&export_id));
                    status_notice.set(Some(StorageNotice::ExportRemoved {
                        path: export_path.clone(),
                        peer_name: peer_name.clone(),
                    }));
                    on_refresh.run(());
                    context.toast_with(
                        "Cluster.storageExportRemovedToast",
                        &[("path", &export_path), ("peer", &peer_name)],
                        false,
                    );
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, StorageFocusTarget::ExportPathInput);
                    }
                }
                Err(api_err) => {
                    mutation_error.set(Some(api_err));
                }
            }
        });
    };

    let submit_create_mount = move || {
        if gate.is_busy_untracked() || !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        if !supports_storage_catalog(&peer) || peer.state == "down" {
            return;
        }
        let snapshot = state.get_untracked();
        let req = match build_create_mount_request(
            snapshot.selected_remote_export(),
            snapshot.mount_writable,
            &snapshot.mounts,
        ) {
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
        let path = peer_mounts_path(&peer.id);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(Some(StorageAction::CreateMount));
        let origin = focused_element();
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result =
                peer_api_request::<CreatePeerMountResponse>(&path, "POST", Some(&body)).await;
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
                Ok(resp) => {
                    let mounted_remote = resp.mount.remote_path.clone();
                    mounts_fetch_ticket.update(|t| *t = t.wrapping_add(1));
                    state.update(|s| s.apply_mount_created(resp.mount));
                    mounts_load_state.set(SectionLoadState::Ready);
                    mounts_load_error.set(None);
                    status_notice.set(Some(StorageNotice::MountCreated {
                        path: mounted_remote.clone(),
                        peer_name: peer_name.clone(),
                    }));
                    on_refresh.run(());
                    context.toast_with(
                        "Cluster.storageMountCreatedToast",
                        &[("path", &mounted_remote), ("peer", &peer_name)],
                        false,
                    );
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, StorageFocusTarget::MountSubmit);
                    }
                }
                Err(api_err) => {
                    mutation_error.set(Some(api_err));
                    if save_may_move_focus(origin.as_ref()) {
                        focus.schedule(token, peer_id, StorageFocusTarget::MountSubmit);
                    }
                }
            }
        });
    };

    let confirm_remove_mount = move |mount_id: String, remote_path: String| {
        if gate.is_busy_untracked() || !context.is_admin_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let req = DeletePeerMountRequest {
            mount_id: mount_id.clone(),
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
        let path = peer_mounts_path(&peer.id);
        mutation_error.set(None);
        status_notice.set(None);
        active_action.set(Some(StorageAction::RemoveMount(mount_id.clone())));
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result = peer_api_request::<Value>(&path, "DELETE", Some(&body)).await;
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
                Ok(_) => {
                    mounts_fetch_ticket.update(|t| *t = t.wrapping_add(1));
                    state.update(|s| s.apply_mount_removed(&mount_id));
                    status_notice.set(Some(StorageNotice::MountRemoved {
                        path: remote_path.clone(),
                        peer_name: peer_name.clone(),
                    }));
                    on_refresh.run(());
                    context.toast_with(
                        "Cluster.storageMountRemovedToast",
                        &[("path", &remote_path)],
                        false,
                    );
                }
                Err(api_err) => {
                    mutation_error.set(Some(api_err));
                }
            }
        });
    };

    let modal_title = Signal::derive(move || {
        let name = target.with(|peer| peer.as_ref().map(|p| p.name.clone()).unwrap_or_default());
        tt_with(context, "Cluster.storageModalTitle", &[("peer", &name)])
    });
    let peer_name_memo = Memo::new(move |_| {
        target.with(|peer| peer.as_ref().map(|p| p.name.clone()).unwrap_or_default())
    });
    let peer_tunnel_ip_memo = Memo::new(move |_| {
        target.with(|peer| {
            peer.as_ref()
                .map(|p| p.tunnel_ip.clone())
                .unwrap_or_default()
        })
    });
    let peer_state_memo = Memo::new(move |_| {
        target.with(|peer| peer.as_ref().map(|p| p.state.clone()).unwrap_or_default())
    });
    let peer_is_down = Memo::new(move |_| peer_state_memo.get() == "down");
    let storage_supported =
        Memo::new(move |_| target.with(|peer| peer.as_ref().is_some_and(supports_storage_catalog)));
    let exports_list = Memo::new(move |_| state.with(|s| s.exports.clone()));
    let confirm_export_id = Memo::new(move |_| state.with(|s| s.confirm_remove_export_id.clone()));
    let mounts_list = Memo::new(move |_| state.with(|s| s.mounts.clone()));
    let confirm_mount_id = Memo::new(move |_| state.with(|s| s.confirm_remove_mount_id.clone()));
    let available_exports_list = Memo::new(move |_| state.with(|s| s.available_exports.clone()));
    let has_available_exports = Memo::new(move |_| state.with(|s| !s.available_exports.is_empty()));
    let selected_export_id_memo = Memo::new(move |_| state.with(|s| s.selected_export_id.clone()));
    let has_selected_export =
        Memo::new(move |_| state.with(|s| s.selected_remote_export().is_some()));
    let selected_already_mounted = Memo::new(move |_| {
        state.with(|s| {
            s.selected_remote_export()
                .is_some_and(|exp| is_export_already_mounted(exp, &s.mounts))
        })
    });
    let selected_allows_write = Memo::new(move |_| {
        state.with(|s| {
            s.selected_remote_export()
                .is_some_and(|exp| exp.writable && !is_export_already_mounted(exp, &s.mounts))
        })
    });
    let mount_writable_memo = Memo::new(move |_| state.with(|s| s.mount_writable));
    let catalog_error_memo = Memo::new(move |_| state.with(|s| s.catalog_error.clone()));
    let catalog_error_signal = Signal::derive(move || catalog_error_memo.get());

    view! {
        <Modal open=open title=modal_title>
            <div node_ref=body_ref class="af-v2-modal-body af-cluster-modal-body af-cluster-storage-modal">
                {move || {
                    if storage_supported.get() {
                        return None;
                    }
                    let locale = crate::tabs::l10n::locale(context);
                    let hint = target.with(|peer| {
                        peer.as_ref().and_then(|peer| compatibility_guidance(&locale, peer))
                    });
                    hint.map(|text| view! {
                        <div
                            role="status"
                            data-testid="cluster-storage-compat-warning"
                            class="af-v2-callout"
                            data-tone="warn"
                        >
                            <Icon name=IconName::TriangleAlert />
                            <p class="af-v2-callout-body">{text}</p>
                        </div>
                    })
                }}

                <Show when=move || peer_is_down.get()>
                    <div
                        role="status"
                        data-testid="cluster-storage-down-warning"
                        class="af-v2-callout"
                        data-tone="warn"
                    >
                        <Icon name=IconName::TriangleAlert />
                        <p class="af-v2-callout-body">
                            {move || {
                                let peer = peer_name_memo.get();
                                tt_with(context, "Cluster.storageDownWarning", &[("peer", &peer)])
                            }}
                        </p>
                    </div>
                </Show>

                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    let threshold = rtt_warn_ms.get();
                    target
                        .with(|peer| {
                            peer.as_ref()
                                .and_then(|p| format_high_latency_banner(&locale, p, threshold))
                        })
                        .map(|warning| {
                            view! {
                                <div
                                    role="status"
                                    data-testid="cluster-storage-latency-warning"
                                    class="af-v2-callout"
                                    data-tone="warn"
                                >
                                    <Icon name=IconName::TriangleAlert />
                                    <p class="af-v2-callout-body">{warning}</p>
                                </div>
                            }
                        })
                }}

                <PeerErrorAlert
                    error=mutation_error
                    on_dismiss=Callback::new(move |()| mutation_error.set(None))
                />

                {move || {
                    status_notice.get().map(|notice| {
                        let text = match notice {
                            StorageNotice::ExportCreated { path, peer_name } => tt_with(
                                context,
                                "Cluster.storageExportCreatedStatus",
                                &[("path", &path), ("peer", &peer_name)],
                            ),
                            StorageNotice::ExportRemoved { path, peer_name } => tt_with(
                                context,
                                "Cluster.storageExportRemovedStatus",
                                &[("path", &path), ("peer", &peer_name)],
                            ),
                            StorageNotice::MountCreated { path, peer_name } => tt_with(
                                context,
                                "Cluster.storageMountCreatedStatus",
                                &[("path", &path), ("peer", &peer_name)],
                            ),
                            StorageNotice::MountRemoved { path, peer_name } => tt_with(
                                context,
                                "Cluster.storageMountRemovedStatus",
                                &[("path", &path), ("peer", &peer_name)],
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

                // ── Section 1: Local exports (this server -> peer) ──────────────────────
                <section
                    aria-labelledby="cluster-storage-exports-heading"
                    class="af-cluster-modal-sec"
                >
                    <div class="af-cluster-modal-sec-head">
                        <h3
                            id="cluster-storage-exports-heading"
                            class="af-cluster-modal-sec-title"
                        >
                            {move || {
                                let peer = peer_name_memo.get();
                                tt_with(context, "Cluster.storageExportsHeading", &[("peer", &peer)])
                            }}
                        </h3>
                        <p class="af-v2-section-desc">
                            {move || {
                                let peer = peer_name_memo.get();
                                let tunnel_ip = peer_tunnel_ip_memo.get();
                                tt_with(
                                    context,
                                    "Cluster.storageExportsDescription",
                                    &[("peer", &peer), ("tunnel_ip", &tunnel_ip)],
                                )
                            }}
                        </p>
                    </div>

                    <Show when=move || exports_load_state.get() == SectionLoadState::Loading>
                        <p role="status" class="af-cluster-inline-loading">
                            {move || tt(context, "Cluster.storageExportsLoading")}
                        </p>
                    </Show>

                    <Show when=move || exports_load_state.get() == SectionLoadState::Failed>
                        <div class="af-cluster-stack-sm">
                            <PeerErrorAlert error=exports_load_error />
                            <div>
                                <button
                                    id="cluster-storage-exports-retry"
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    on:click=move |_| retry_exports()
                                >
                                    {move || tt(context, "Common.retry")}
                                </button>
                            </div>
                        </div>
                    </Show>

                    {move || {
                        let exports = exports_list.get();
                        let pending_confirm = confirm_export_id.get();
                        let peer_name = peer_name_memo.get();
                        if exports.is_empty() {
                            if exports_load_state.get() == SectionLoadState::Ready {
                                Some(view! {
                                    <div class="af-v2-panel af-v2-empty af-cluster-empty-compact">
                                        <p>
                                            {tt_with(
                                                context,
                                                "Cluster.storageExportsEmpty",
                                                &[("peer", &peer_name)],
                                            )}
                                        </p>
                                    </div>
                                }.into_any())
                            } else {
                                None
                            }
                        } else {
                            Some(view! {
                                <div class="af-v2-panel">
                                    <div
                                        class="af-v2-table-wrap"
                                        tabindex="0"
                                        role="region"
                                        aria-labelledby="cluster-storage-exports-heading"
                                    >
                                        <table
                                            data-testid="cluster-storage-exports-list"
                                            class="af-v2-table"
                                        >
                                            <thead>
                                                <tr>
                                                    <th>{move || tt(context, "Cluster.storageColPath")}</th>
                                                    <th>{move || tt(context, "Cluster.storageColMode")}</th>
                                                    <th class="af-cluster-col-right">
                                                        {move || tt(context, "Cluster.storageColActions")}
                                                    </th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                {exports
                                                    .into_iter()
                                                    .map(|export| {
                                                        let exp_id = export.id.clone();
                                                        let exp_path = export.path.clone();
                                                        let exp_path_for_aria = exp_path.clone();
                                                        let exp_path_for_prompt = exp_path.clone();
                                                        let exp_path_for_remove = exp_path.clone();
                                                        let exp_id_for_open = exp_id.clone();
                                                        let exp_id_for_keep = exp_id.clone();
                                                        let exp_id_for_confirm = exp_id.clone();
                                                        let exp_id_for_busy = exp_id.clone();
                                                        let safe_id = dom_safe_id(&exp_id);
                                                        let confirming =
                                                            pending_confirm.as_deref() == Some(exp_id.as_str());
                                                        let peer_name_row = peer_name.clone();
                                                        let peer_name_prompt = peer_name.clone();
                                                        let mode_key = if export.writable {
                                                            "Cluster.storageExportModeReadWrite"
                                                        } else {
                                                            "Cluster.storageExportModeReadOnly"
                                                        };
                                                        let mode_tone = export.writable.then_some("warn");
                                                        let squash_info = match (export.squash_uid, export.squash_gid) {
                                                            (Some(uid), Some(gid)) => Some((uid.to_string(), gid.to_string())),
                                                            _ => None,
                                                        };
                                                        let system_gid_warning = export
                                                            .writable
                                                            .then_some(export.squash_gid)
                                                            .flatten()
                                                            .filter(|&gid| gid > 0 && gid < 1000)
                                                            .map(|gid| gid.to_string());
                                                        let created_at = export.created_at.trim().to_string();

                                                        view! {
                                                            <tr>
                                                                <td>
                                                                    <div class="af-cluster-stack-xs">
                                                                        <code class="af-v2-mono af-cluster-break">
                                                                            {path_with_breaks(&exp_path)}
                                                                        </code>
                                                                        {squash_info.map(|(uid, gid)| {
                                                                            view! {
                                                                                <p class="af-cluster-submeta">
                                                                                    {move || {
                                                                                        let tpl = tt(
                                                                                            context,
                                                                                            "Cluster.storageExportOwnerMapping",
                                                                                        );
                                                                                        render_template_with_mono(
                                                                                            &tpl,
                                                                                            &[("uid", &uid), ("gid", &gid)],
                                                                                        )
                                                                                    }}
                                                                                </p>
                                                                            }
                                                                        })}
                                                                        {system_gid_warning.map(|gid| {
                                                                            view! {
                                                                                <p class="af-cluster-warn-note">
                                                                                    {move || tt_with(
                                                                                        context,
                                                                                        "Cluster.storageExportSystemGidWarning",
                                                                                        &[("gid", &gid)],
                                                                                    )}
                                                                                </p>
                                                                            }
                                                                        })}
                                                                        {(!created_at.is_empty()).then(|| {
                                                                            view! {
                                                                                <p class="af-cluster-submeta af-cluster-tabular">
                                                                                    {move || tt_with(
                                                                                        context,
                                                                                        "Cluster.storageExportCreatedAt",
                                                                                        &[("created_at", &created_at)],
                                                                                    )}
                                                                                </p>
                                                                            }
                                                                        })}
                                                                    </div>
                                                                </td>
                                                                <td>
                                                                    <span
                                                                        class="af-v2-chip af-cluster-chip-inline"
                                                                        data-tone=mode_tone
                                                                    >
                                                                        {move || tt(context, mode_key)}
                                                                    </span>
                                                                </td>
                                                                <td class="af-cluster-col-right">
                                                                    {if confirming {
                                                                        view! {
                                                                            <div class="af-cluster-confirm-inline">
                                                                                <p class="af-cluster-danger-prompt">
                                                                                    {move || tt_with(
                                                                                        context,
                                                                                        "Cluster.storageExportRemoveConfirmPrompt",
                                                                                        &[("path", &exp_path_for_prompt), ("peer", &peer_name_prompt)],
                                                                                    )}
                                                                                </p>
                                                                                <div class="af-cluster-confirm-btns">
                                                                                    <button
                                                                                        id=format!("cluster-storage-export-keep-{safe_id}")
                                                                                        type="button"
                                                                                        class="af-v2-btn af-v2-btn--sm"
                                                                                        data-variant="ghost"
                                                                                        disabled=move || gate.is_busy()
                                                                                        on:click=move |_| {
                                                                                            state.update(|s| s.confirm_remove_export_id = None);
                                                                                            if let Some(peer) = target.get_untracked() {
                                                                                                let token = gate.current_token(context.session_epoch);
                                                                                                focus.schedule(
                                                                                                    token,
                                                                                                    peer.id,
                                                                                                    StorageFocusTarget::ExportRemoveOpen(exp_id_for_keep.clone()),
                                                                                                );
                                                                                            }
                                                                                        }
                                                                                    >
                                                                                        {move || tt(context, "Cluster.storageExportRemoveKeepAction")}
                                                                                    </button>
                                                                                    <button
                                                                                        id=format!("cluster-storage-export-confirm-{safe_id}")
                                                                                        type="button"
                                                                                        class="af-v2-btn af-v2-btn--sm"
                                                                                        data-tone="danger"
                                                                                        disabled=move || gate.is_busy()
                                                                                        on:click=move |_| {
                                                                                            confirm_remove_export(
                                                                                                exp_id_for_confirm.clone(),
                                                                                                exp_path_for_remove.clone(),
                                                                                            );
                                                                                        }
                                                                                    >
                                                                                        {move || {
                                                                                            if active_action.get()
                                                                                                == Some(StorageAction::RemoveExport(exp_id_for_busy.clone()))
                                                                                            {
                                                                                                tt(context, "Cluster.storageExportRemoving")
                                                                                            } else {
                                                                                                tt(context, "Cluster.storageExportRemoveConfirmAction")
                                                                                            }
                                                                                        }}
                                                                                    </button>
                                                                                </div>
                                                                            </div>
                                                                        }.into_any()
                                                                    } else {
                                                                        view! {
                                                                            <button
                                                                                id=format!("cluster-storage-export-remove-{safe_id}")
                                                                                type="button"
                                                                                class="af-v2-btn af-v2-btn--sm"
                                                                                data-variant="ghost"
                                                                                disabled=move || gate.is_busy()
                                                                                aria-label=move || tt_with(
                                                                                    context,
                                                                                    "Cluster.storageExportRemoveAria",
                                                                                    &[("path", &exp_path_for_aria), ("peer", &peer_name_row)],
                                                                                )
                                                                                on:click=move |_| {
                                                                                    mutation_error.set(None);
                                                                                    state.update(|s| {
                                                                                        s.confirm_remove_export_id = Some(exp_id_for_open.clone());
                                                                                        s.confirm_remove_mount_id = None;
                                                                                    });
                                                                                    if let Some(peer) = target.get_untracked() {
                                                                                        let token = gate.current_token(context.session_epoch);
                                                                                        focus.schedule(
                                                                                            token,
                                                                                            peer.id,
                                                                                            StorageFocusTarget::ExportRemoveKeep(exp_id_for_open.clone()),
                                                                                        );
                                                                                    }
                                                                                }
                                                                            >
                                                                                <Icon name=IconName::Trash />
                                                                                <span>{move || tt(context, "Cluster.storageExportRemoveAction")}</span>
                                                                            </button>
                                                                        }.into_any()
                                                                    }}
                                                                </td>
                                                            </tr>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </tbody>
                                        </table>
                                    </div>
                                </div>
                            }.into_any())
                        }
                    }}

                    <form
                        class="af-v2-panel af-cluster-panel-form"
                        on:submit=move |event| {
                            event.prevent_default();
                            submit_create_export();
                        }
                    >
                        <div class="af-v2-field">
                            <label for="cluster-storage-export-path">
                                {move || tt(context, "Cluster.storageExportPathLabel")}
                            </label>
                            <div class="af-cluster-path-row">
                                <input
                                    id="cluster-storage-export-path"
                                    type="text"
                                    data-af-autofocus="true"
                                    autocomplete="off"
                                    aria-describedby="cluster-storage-export-path-hint"
                                    class="af-v2-input af-v2-mono af-cluster-path-input"
                                    placeholder=move || tt(context, "Cluster.storageExportPathPlaceholder")
                                    disabled=move || gate.is_busy() || !storage_supported.get()
                                    prop:value=move || state.with(|s| s.export_path.clone())
                                    on:input=move |event| {
                                        mutation_error.set(None);
                                        let next = event_target_value(&event);
                                        state.update(|s| s.export_path = next);
                                    }
                                />
                                <button
                                    id="cluster-storage-browse-toggle"
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    disabled=move || gate.is_busy() || !storage_supported.get()
                                    aria-expanded=move || browser_open.get().to_string()
                                    on:click=move |_| {
                                        let next = !browser_open.get_untracked();
                                        browser_open.set(next);
                                        if next {
                                            let start = initial_browser_path(
                                                &state.with_untracked(|s| s.export_path.clone()),
                                            );
                                            fetch_local_dir(start);
                                        }
                                    }
                                >
                                    {move || {
                                        if browser_open.get() {
                                            tt(context, "Cluster.storageHideBrowserAction")
                                        } else {
                                            tt(context, "Cluster.storageBrowseFoldersAction")
                                        }
                                    }}
                                </button>
                            </div>
                            <p id="cluster-storage-export-path-hint" class="af-cluster-submeta">
                                {move || tt(context, "Cluster.storageExportPathHint")}
                            </p>
                        </div>

                        <Show when=move || browser_open.get()>
                            <div
                                data-testid="cluster-storage-folder-browser"
                                class="af-cluster-fs-browser"
                            >
                                <div class="af-cluster-fs-head">
                                    <h4 class="af-v2-row-title">
                                        {move || tt(context, "Cluster.storageBrowserHeading")}
                                    </h4>
                                    <div class="af-cluster-fs-roots">
                                        <span class="af-cluster-submeta">
                                            {move || tt(context, "Cluster.storageBrowserRootsLabel")}
                                        </span>
                                        {LOCAL_FS_QUICK_ROOTS
                                            .into_iter()
                                            .map(|root| {
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="af-v2-chip af-cluster-chip-inline af-v2-mono"
                                                        disabled=move || browser_loading.get()
                                                        on:click=move |_| fetch_local_dir(root.to_string())
                                                    >
                                                        {root}
                                                    </button>
                                                }
                                            })
                                            .collect_view()}
                                    </div>
                                </div>

                                {move || {
                                    browser_listing.get().map(|listing| {
                                        let current = listing.current_path.clone();
                                        let current_for_use = current.clone();
                                        let parent = listing.parent_path.clone();
                                        let has_parent = parent.is_some();
                                        view! {
                                            <div class="af-cluster-fs-bar">
                                                <p class="af-cluster-submeta af-cluster-break">
                                                    {move || {
                                                        let tpl = tt(
                                                            context,
                                                            "Cluster.storageBrowserCurrentPath",
                                                        );
                                                        render_template_with_mono(
                                                            &tpl,
                                                            &[("path", &current)],
                                                        )
                                                    }}
                                                </p>
                                                <div class="af-cluster-fs-actions">
                                                    <button
                                                        id="cluster-storage-browser-up"
                                                        type="button"
                                                        class="af-v2-btn af-v2-btn--sm"
                                                        data-variant="ghost"
                                                        disabled=move || {
                                                            browser_loading.get() || !has_parent
                                                        }
                                                        on:click=move |_| {
                                                            if let Some(p) = parent.clone() {
                                                                fetch_local_dir(p);
                                                            }
                                                        }
                                                    >
                                                        {move || tt(context, "Cluster.storageBrowserUpAction")}
                                                    </button>
                                                    <button
                                                        id="cluster-storage-browser-use"
                                                        type="button"
                                                        class="af-v2-btn af-v2-btn--sm"
                                                        disabled=move || browser_loading.get()
                                                        on:click=move |_| {
                                                            mutation_error.set(None);
                                                            state.update(|s| {
                                                                s.export_path = current_for_use.clone();
                                                            });
                                                            browser_open.set(false);
                                                        }
                                                    >
                                                        {move || tt(context, "Cluster.storageBrowserUseFolderAction")}
                                                    </button>
                                                </div>
                                            </div>
                                        }
                                    })
                                }}

                                <Show when=move || browser_loading.get()>
                                    <p role="status" class="af-cluster-inline-loading">
                                        {move || tt(context, "Cluster.storageBrowserLoading")}
                                    </p>
                                </Show>

                                <PeerErrorAlert error=browser_error />

                                <Show when=move || !browser_loading.get() && browser_error.with(Option::is_none)>
                                    {move || {
                                        let listing = browser_listing.get()?;
                                        if listing.directories.is_empty() {
                                            return Some(view! {
                                                <p class="af-cluster-submeta af-cluster-fs-empty">
                                                    {move || tt(context, "Cluster.storageBrowserEmpty")}
                                                </p>
                                            }.into_any());
                                        }
                                        let base = listing.current_path.clone();
                                        Some(view! {
                                            <div class="af-v2-rows af-cluster-fs-list">
                                                {listing
                                                    .directories
                                                    .into_iter()
                                                    .map(|name| {
                                                        let label = name.clone();
                                                        let base_for_click = base.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="af-cluster-fs-row af-v2-mono"
                                                                on:click=move |_| {
                                                                    match join_local_child_dir(&base_for_click, &name) {
                                                                        Ok(child) => fetch_local_dir(child),
                                                                        Err(key) => {
                                                                            browser_error.set(Some(PeerApiError::client(tt(context, key))));
                                                                        }
                                                                    }
                                                                }
                                                            >
                                                                <span>{label}</span>
                                                            </button>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </div>
                                        }.into_any())
                                    }}
                                </Show>
                            </div>
                        </Show>

                        <div class="af-cluster-stack-sm">
                            <div class="af-cluster-switch-row">
                                <label
                                    for="cluster-storage-export-writable"
                                    class="af-cluster-switch-label"
                                >
                                    {move || {
                                        let peer = peer_name_memo.get();
                                        tt_with(
                                            context,
                                            "Cluster.storageExportWritableLabel",
                                            &[("peer", &peer)],
                                        )
                                    }}
                                </label>
                                <input
                                    id="cluster-storage-export-writable"
                                    type="checkbox"
                                    role="switch"
                                    class="af-v2-switch"
                                    aria-checked=move || {
                                        if state.with(|s| s.export_writable) {
                                            "true"
                                        } else {
                                            "false"
                                        }
                                    }
                                    disabled=move || gate.is_busy() || !storage_supported.get()
                                    prop:checked=move || state.with(|s| s.export_writable)
                                    on:change=move |event| {
                                        let checked = event_target_checked(&event);
                                        state.update(|s| s.export_writable = checked);
                                    }
                                />
                            </div>

                            <Show
                                when=move || state.with(|s| s.export_writable)
                                fallback=move || {
                                    view! {
                                        <p class="af-cluster-submeta">
                                            {move || {
                                                let peer = peer_name_memo.get();
                                                tt_with(
                                                    context,
                                                    "Cluster.storageExportReadOnlyDefaultNote",
                                                    &[("peer", &peer)],
                                                )
                                            }}
                                        </p>
                                    }
                                }
                            >
                                <div
                                    role="alert"
                                    data-testid="cluster-export-write-warning"
                                    class="af-v2-callout"
                                    data-tone="warn"
                                >
                                    <Icon name=IconName::TriangleAlert />
                                    <p class="af-v2-callout-body">
                                        {move || {
                                            let peer = peer_name_memo.get();
                                            let tunnel_ip = peer_tunnel_ip_memo.get();
                                            tt_with(
                                                context,
                                                "Cluster.storageExportWriteWarning",
                                                &[("peer", &peer), ("tunnel_ip", &tunnel_ip)],
                                            )
                                        }}
                                    </p>
                                </div>
                            </Show>
                        </div>

                        <div class="af-cluster-modal-footer">
                            <button
                                id="cluster-storage-export-submit"
                                type="submit"
                                class="af-v2-btn-primary af-v2-btn-primary--sm"
                                disabled=move || gate.is_busy() || !storage_supported.get()
                            >
                                {move || {
                                    if active_action.get() == Some(StorageAction::CreateExport) {
                                        tt(context, "Cluster.storageExportSubmitting")
                                    } else {
                                        tt(context, "Cluster.storageExportSubmitAction")
                                    }
                                }}
                            </button>
                        </div>
                    </form>
                </section>

                // ── Section 2: Local mounts & remote export catalog (peer -> this server) ──
                <section
                    aria-labelledby="cluster-storage-mounts-heading"
                    class="af-cluster-modal-sec af-cluster-modal-sec--divided"
                >
                    <div class="af-cluster-modal-sec-head">
                        <h3
                            id="cluster-storage-mounts-heading"
                            class="af-cluster-modal-sec-title"
                        >
                            {move || {
                                let peer = peer_name_memo.get();
                                tt_with(context, "Cluster.storageMountsHeading", &[("peer", &peer)])
                            }}
                        </h3>
                        <p class="af-v2-section-desc">
                            {move || tt(context, "Cluster.storageMountsDescription")}
                        </p>
                    </div>

                    <div
                        data-testid="cluster-storage-media-safety"
                        class="af-v2-callout"
                        data-tone="info"
                    >
                        <Icon name=IconName::CircleAlert />
                        <div class="min-w-0">
                            <p class="af-v2-callout-title">
                                {move || tt(context, "Cluster.storageMediaSafetyHeading")}
                            </p>
                            <ul class="af-cluster-safety-list">
                                <li>{move || tt(context, "Cluster.storageMediaSafetyInteriorRule")}</li>
                                <li>{move || tt(context, "Cluster.storageMediaSafetyJellyfin")}</li>
                                <li>{move || tt(context, "Cluster.storageMediaSafetyPlex")}</li>
                                <li>{move || tt(context, "Cluster.storageMediaSafetyEmbyArr")}</li>
                            </ul>
                        </div>
                    </div>

                    <Show when=move || mounts_load_state.get() == SectionLoadState::Loading>
                        <p role="status" class="af-cluster-inline-loading">
                            {move || tt(context, "Cluster.storageMountsLoading")}
                        </p>
                    </Show>

                    <Show when=move || mounts_load_state.get() == SectionLoadState::Failed>
                        <div class="af-cluster-stack-sm">
                            <PeerErrorAlert error=mounts_load_error />
                            <div>
                                <button
                                    id="cluster-storage-mounts-retry"
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    on:click=move |_| retry_mounts()
                                >
                                    {move || tt(context, "Common.retry")}
                                </button>
                            </div>
                        </div>
                    </Show>

                    // Stored local mounts (always visible and removable even when remote catalog fails).
                    {move || {
                        let mounts = mounts_list.get();
                        let pending_confirm = confirm_mount_id.get();
                        let peer_name = peer_name_memo.get();
                        let peer_state = peer_state_memo.get();
                        if mounts.is_empty() {
                            if mounts_load_state.get() == SectionLoadState::Ready {
                                Some(view! {
                                    <div class="af-v2-panel af-v2-empty af-cluster-empty-compact">
                                        <p>
                                            {tt_with(
                                                context,
                                                "Cluster.storageMountsEmpty",
                                                &[("peer", &peer_name)],
                                            )}
                                        </p>
                                    </div>
                                }.into_any())
                            } else {
                                None
                            }
                        } else {
                            Some(view! {
                                <ul
                                    data-testid="cluster-storage-mounts-list"
                                    role="list"
                                    aria-labelledby="cluster-storage-mounts-heading"
                                    class="af-cluster-storage-mounts af-cluster-list"
                                >
                                    {mounts
                                        .into_iter()
                                        .map(|mount| {
                                            let mount_id = mount.id.clone();
                                            let remote_path = mount.remote_path.clone();
                                            let remote_for_copy_aria = remote_path.clone();
                                            let remote_for_remove_aria = remote_path.clone();
                                            let remote_for_prompt = remote_path.clone();
                                            let remote_for_confirm = remote_path.clone();
                                            let mount_id_for_open = mount_id.clone();
                                            let mount_id_for_keep = mount_id.clone();
                                            let mount_id_for_confirm = mount_id.clone();
                                            let mount_id_for_busy = mount_id.clone();
                                            let safe_id = dom_safe_id(&mount_id);
                                            let confirming =
                                                pending_confirm.as_deref() == Some(mount_id.as_str());
                                            let peer_name_aria = peer_name.clone();
                                            let peer_name_prompt = peer_name.clone();
                                            let (state_key, state_tone) =
                                                mount_state_presentation(&mount.state, &peer_state);
                                            let state_v2_tone = v2_tone(state_tone);
                                            let state_hint =
                                                mount_state_hint_key(&mount.state, &peer_state);
                                            let mode_key = if mount.writable {
                                                "Cluster.storageExportModeReadWrite"
                                            } else {
                                                "Cluster.storageExportModeReadOnly"
                                            };
                                            let purpose_key = mount_purpose_label_key(&mount.purpose);
                                            let library_path = app_library_hint_path(&mount.mount_path);
                                            let last_error = mount
                                                .last_error
                                                .clone()
                                                .filter(|msg| !msg.trim().is_empty());

                                            view! {
                                                <li class="af-cluster-storage-item af-cluster-mount-item">
                                                    <div class="af-cluster-mount-head">
                                                        <div class="af-cluster-mount-source">
                                                            <code class="af-v2-mono af-cluster-mount-path">
                                                                {path_with_breaks(&remote_path)}
                                                            </code>
                                                            <span class="af-v2-chip af-cluster-chip-inline">
                                                                {move || tt(context, mode_key)}
                                                            </span>
                                                            {purpose_key.map(|p_key| {
                                                                view! {
                                                                    <span class="af-v2-chip af-cluster-chip-inline">
                                                                        {move || tt(context, p_key)}
                                                                    </span>
                                                                }
                                                            })}
                                                        </div>
                                                        <div class="af-cluster-mount-side">
                                                            <span
                                                                class="af-v2-status af-cluster-nowrap"
                                                                data-tone=state_v2_tone
                                                            >
                                                                <span
                                                                    class="af-v2-dot"
                                                                    data-tone=state_v2_tone
                                                                    aria-hidden="true"
                                                                ></span>
                                                                {move || tt(context, state_key)}
                                                            </span>
                                                            {if confirming {
                                                                view! {
                                                                    <div class="af-cluster-confirm-inline">
                                                                        <p class="af-cluster-danger-prompt">
                                                                            {move || tt_with(
                                                                                context,
                                                                                "Cluster.storageMountRemoveConfirmPrompt",
                                                                                &[("path", &remote_for_prompt), ("peer", &peer_name_prompt)],
                                                                            )}
                                                                        </p>
                                                                        <div class="af-cluster-confirm-btns">
                                                                            <button
                                                                                id=format!("cluster-storage-mount-keep-{safe_id}")
                                                                                type="button"
                                                                                class="af-v2-btn af-v2-btn--sm"
                                                                                data-variant="ghost"
                                                                                disabled=move || gate.is_busy()
                                                                                on:click=move |_| {
                                                                                    state.update(|s| s.confirm_remove_mount_id = None);
                                                                                    if let Some(peer) = target.get_untracked() {
                                                                                        let token = gate.current_token(context.session_epoch);
                                                                                        focus.schedule(
                                                                                            token,
                                                                                            peer.id,
                                                                                            StorageFocusTarget::MountRemoveOpen(mount_id_for_keep.clone()),
                                                                                        );
                                                                                    }
                                                                                }
                                                                            >
                                                                                {move || tt(context, "Cluster.storageMountRemoveKeepAction")}
                                                                            </button>
                                                                            <button
                                                                                id=format!("cluster-storage-mount-confirm-{safe_id}")
                                                                                type="button"
                                                                                class="af-v2-btn af-v2-btn--sm"
                                                                                data-tone="danger"
                                                                                disabled=move || gate.is_busy()
                                                                                on:click=move |_| {
                                                                                    confirm_remove_mount(
                                                                                        mount_id_for_confirm.clone(),
                                                                                        remote_for_confirm.clone(),
                                                                                    );
                                                                                }
                                                                            >
                                                                                {move || {
                                                                                    if active_action.get()
                                                                                        == Some(StorageAction::RemoveMount(mount_id_for_busy.clone()))
                                                                                    {
                                                                                        tt(context, "Cluster.storageMountRemoving")
                                                                                    } else {
                                                                                        tt(context, "Cluster.storageMountRemoveConfirmAction")
                                                                                    }
                                                                                }}
                                                                            </button>
                                                                        </div>
                                                                    </div>
                                                                }.into_any()
                                                            } else {
                                                                view! {
                                                                    <button
                                                                        id=format!("cluster-storage-mount-remove-{safe_id}")
                                                                        type="button"
                                                                        class="af-v2-btn af-v2-btn--sm"
                                                                        data-variant="ghost"
                                                                        disabled=move || gate.is_busy()
                                                                        aria-label=move || tt_with(
                                                                            context,
                                                                            "Cluster.storageMountRemoveAria",
                                                                            &[("path", &remote_for_remove_aria), ("peer", &peer_name_aria)],
                                                                        )
                                                                        on:click=move |_| {
                                                                            mutation_error.set(None);
                                                                            state.update(|s| {
                                                                                s.confirm_remove_mount_id = Some(mount_id_for_open.clone());
                                                                                s.confirm_remove_export_id = None;
                                                                            });
                                                                            if let Some(peer) = target.get_untracked() {
                                                                                let token = gate.current_token(context.session_epoch);
                                                                                focus.schedule(
                                                                                    token,
                                                                                    peer.id,
                                                                                    StorageFocusTarget::MountRemoveKeep(mount_id_for_open.clone()),
                                                                                );
                                                                            }
                                                                        }
                                                                    >
                                                                        <Icon name=IconName::Trash />
                                                                        <span>{move || tt(context, "Cluster.storageMountRemoveAction")}</span>
                                                                    </button>
                                                                }.into_any()
                                                            }}
                                                        </div>
                                                    </div>
                                                    {match library_path {
                                                        Some(lib_path) => {
                                                            let copy_value = lib_path.clone();
                                                            view! {
                                                                <div class="af-cluster-mount-lib">
                                                                    <span class="af-v2-fact-label af-cluster-mount-lib-label">
                                                                        {move || tt(context, "Cluster.storageColLibraryPath")}
                                                                    </span>
                                                                    <div class="af-cluster-lib-inline">
                                                                        <code
                                                                            data-testid="storage-mount-library-path"
                                                                            class="af-v2-mono af-cluster-lib-path"
                                                                        >
                                                                            {path_with_breaks(&lib_path)}
                                                                        </code>
                                                                        <button
                                                                            type="button"
                                                                            class="af-v2-icon-btn af-v2-icon-btn--sm"
                                                                            aria-label=move || tt_with(
                                                                                context,
                                                                                "Cluster.storageCopyLibraryPathAria",
                                                                                &[("path", &remote_for_copy_aria)],
                                                                            )
                                                                            title=move || tt(context, "Cluster.storageCopyLibraryPathAction")
                                                                            on:click=move |_| {
                                                                                copy_text_to_clipboard(context, copy_value.clone());
                                                                            }
                                                                        >
                                                                            <Icon name=IconName::Copy />
                                                                        </button>
                                                                    </div>
                                                                </div>
                                                                <p class="af-cluster-submeta">
                                                                    {move || tt(context, "Cluster.storageMountLibraryPathHint")}
                                                                </p>
                                                            }.into_any()
                                                        }
                                                        None => view! {
                                                            <p class="af-cluster-submeta">
                                                                {move || tt(context, "Cluster.storageMountLibraryPathUnavailable")}
                                                            </p>
                                                        }.into_any(),
                                                    }}
                                                    {state_hint.map(|hint_key| {
                                                        view! {
                                                            <p class="af-cluster-submeta">
                                                                {move || tt(context, hint_key)}
                                                            </p>
                                                        }
                                                    })}
                                                    {last_error.map(|err_msg| {
                                                        view! {
                                                            <p role="status" class="af-cluster-danger-prompt">
                                                                <strong>
                                                                    {move || tt(context, "Cluster.lastErrorLabel")}
                                                                </strong>
                                                                ": "
                                                                {err_msg}
                                                            </p>
                                                        }
                                                    })}
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                            }.into_any())
                        }
                    }}

                    // Remote export catalog & new mount creation form.
                    <div class="af-v2-panel af-cluster-panel-form">
                        <div class="af-cluster-modal-sec-head">
                            <h4 class="af-v2-row-title">
                                {move || {
                                    let peer = peer_name_memo.get();
                                    tt_with(context, "Cluster.storageAvailableHeading", &[("peer", &peer)])
                                }}
                            </h4>
                            <p class="af-v2-row-desc">
                                {move || {
                                    let peer = peer_name_memo.get();
                                    tt_with(context, "Cluster.storageAvailableDescription", &[("peer", &peer)])
                                }}
                            </p>
                        </div>

                        <Show when=move || catalog_error_signal.with(Option::is_some)>
                            <div
                                data-testid="cluster-storage-catalog-error"
                                class="af-cluster-stack-sm"
                            >
                                <p class="af-cluster-submeta">
                                    {move || tt(context, "Cluster.storageAvailableUnavailableNote")}
                                </p>
                                <PeerErrorAlert error=catalog_error_signal />
                                <div>
                                    <button
                                        id="cluster-storage-retry-catalog"
                                        type="button"
                                        class="af-v2-btn af-v2-btn--sm"
                                        disabled=move || {
                                            gate.is_busy()
                                                || mounts_load_state.get() == SectionLoadState::Loading
                                        }
                                        on:click=move |_| retry_mounts()
                                    >
                                        {move || tt(context, "Cluster.storageRetryCatalogAction")}
                                    </button>
                                </div>
                            </div>
                        </Show>

                        <Show when=move || {
                            mounts_load_state.get() == SectionLoadState::Ready
                                && catalog_error_memo.with(Option::is_none)
                        }>
                            <Show
                                when=move || has_available_exports.get()
                                fallback=move || {
                                    view! {
                                        <p class="af-cluster-submeta">
                                            {move || {
                                                let peer_name = peer_name_memo.get();
                                                tt_with(
                                                    context,
                                                    "Cluster.storageAvailableEmpty",
                                                    &[("peer", &peer_name)],
                                                )
                                            }}
                                        </p>
                                    }
                                }
                            >
                                <form
                                    class="af-cluster-stack-sm"
                                    on:submit=move |event| {
                                        event.prevent_default();
                                        submit_create_mount();
                                    }
                                >
                                    <div class="af-v2-field">
                                        <label for="cluster-storage-mount-export">
                                            {move || tt(context, "Cluster.storageAvailableSelectLabel")}
                                        </label>
                                        <select
                                            id="cluster-storage-mount-export"
                                            class="af-v2-select"
                                            disabled=move || {
                                                gate.is_busy()
                                                    || !storage_supported.get()
                                                    || peer_is_down.get()
                                            }
                                            prop:value=move || selected_export_id_memo.get()
                                            on:change=move |event| {
                                                mutation_error.set(None);
                                                let next_id = event_target_value(&event);
                                                state.update(|s| s.select_remote_export(next_id));
                                            }
                                        >
                                            {move || {
                                                let locale = crate::tabs::l10n::locale(context);
                                                let available = available_exports_list.get();
                                                let mounts = mounts_list.get();
                                                available
                                                    .into_iter()
                                                    .map(|exp| {
                                                        let mounted = is_export_already_mounted(&exp, &mounts);
                                                        let opt_key = if mounted {
                                                            "Cluster.storageAvailableOptionMounted"
                                                        } else if exp.writable {
                                                            "Cluster.storageAvailableOptionReadWrite"
                                                        } else {
                                                            "Cluster.storageAvailableOptionReadOnly"
                                                        };
                                                        let label = translate_with(
                                                            &locale,
                                                            opt_key,
                                                            &[("path", &exp.path)],
                                                        );
                                                        view! {
                                                            <option value=exp.id>{label}</option>
                                                        }
                                                    })
                                                    .collect_view()
                                            }}
                                        </select>
                                    </div>

                                    <Show when=move || selected_already_mounted.get()>
                                        <p class="af-cluster-submeta">
                                            {move || tt(context, "Cluster.storageAvailableAlreadyMountedNote")}
                                        </p>
                                    </Show>

                                    <div class="af-cluster-stack-sm">
                                        <div class="af-cluster-switch-row">
                                            <label
                                                for="cluster-storage-mount-writable"
                                                class="af-cluster-switch-label"
                                            >
                                                {move || tt(context, "Cluster.storageMountWritableLabel")}
                                            </label>
                                            <input
                                                id="cluster-storage-mount-writable"
                                                type="checkbox"
                                                role="switch"
                                                class="af-v2-switch"
                                                aria-checked=move || {
                                                    if selected_allows_write.get()
                                                        && mount_writable_memo.get()
                                                    {
                                                        "true"
                                                    } else {
                                                        "false"
                                                    }
                                                }
                                                disabled=move || {
                                                    gate.is_busy()
                                                        || !storage_supported.get()
                                                        || peer_is_down.get()
                                                        || !selected_allows_write.get()
                                                }
                                                prop:checked=move || {
                                                    selected_allows_write.get()
                                                        && mount_writable_memo.get()
                                                }
                                                on:change=move |event| {
                                                    let checked = event_target_checked(&event);
                                                    let allowed = selected_allows_write.get_untracked();
                                                    state.update(|s| {
                                                        s.mount_writable = checked && allowed;
                                                    });
                                                }
                                            />
                                        </div>

                                        <Show when=move || {
                                            !selected_allows_write.get()
                                                && !selected_already_mounted.get()
                                        }>
                                            <p
                                                data-testid="cluster-mount-readonly-hint"
                                                class="af-cluster-submeta"
                                            >
                                                {move || {
                                                    let peer = peer_name_memo.get();
                                                    tt_with(
                                                        context,
                                                        "Cluster.storageMountWritableDisabledHint",
                                                        &[("peer", &peer)],
                                                    )
                                                }}
                                            </p>
                                        </Show>

                                        <Show when=move || {
                                            selected_allows_write.get() && mount_writable_memo.get()
                                        }>
                                            <div
                                                role="alert"
                                                data-testid="cluster-mount-write-warning"
                                                class="af-v2-callout"
                                                data-tone="warn"
                                            >
                                                <Icon name=IconName::TriangleAlert />
                                                <p class="af-v2-callout-body">
                                                    {move || {
                                                        let peer = peer_name_memo.get();
                                                        tt_with(
                                                            context,
                                                            "Cluster.storageMountWriteWarning",
                                                            &[("peer", &peer)],
                                                        )
                                                    }}
                                                </p>
                                            </div>
                                        </Show>
                                    </div>

                                    <div class="af-cluster-modal-footer">
                                        <button
                                            id="cluster-storage-mount-submit"
                                            type="submit"
                                            class="af-v2-btn af-v2-btn--sm"
                                            disabled=move || {
                                                gate.is_busy()
                                                    || !storage_supported.get()
                                                    || peer_is_down.get()
                                                    || selected_already_mounted.get()
                                                    || !has_selected_export.get()
                                            }
                                        >
                                            {move || {
                                                if active_action.get()
                                                    == Some(StorageAction::CreateMount)
                                                {
                                                    tt(context, "Cluster.storageMountSubmitting")
                                                } else {
                                                    tt(context, "Cluster.storageMountSubmitAction")
                                                }
                                            }}
                                        </button>
                                    </div>
                                </form>
                            </Show>
                        </Show>
                    </div>
                </section>
            </div>

            <div class="af-modal-footer af-cluster-modal-footer--split">
                <button
                    id="cluster-storage-refresh"
                    type="button"
                    class="af-v2-btn af-v2-btn--sm"
                    data-variant="ghost"
                    disabled=move || {
                        gate.is_busy()
                            || exports_load_state.get() == SectionLoadState::Loading
                            || mounts_load_state.get() == SectionLoadState::Loading
                    }
                    on:click=move |_| refresh_all()
                >
                    <Icon name=IconName::RefreshCw />
                    <span>{move || tt(context, "Cluster.storageRefreshAction")}</span>
                </button>
                <button
                    id="cluster-storage-close"
                    type="button"
                    class="af-v2-btn af-v2-btn--sm"
                    data-variant="ghost"
                    on:click=move |_| open.set(false)
                >
                    {move || tt(context, "Cluster.storageCloseAction")}
                </button>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn app_library_hint_always_points_strictly_inside_mount_root() {
        assert_eq!(
            app_library_hint_path("/mnt/af-peers/media-2/movies").as_deref(),
            Some("/mnt/af-peers/media-2/movies/library")
        );
        assert_eq!(
            app_library_hint_path(" /mnt/af-peers/media-2/movies/ ").as_deref(),
            Some("/mnt/af-peers/media-2/movies/library")
        );
        assert_eq!(
            app_library_hint_path("/mnt/af-peers/media-2/movies/tv").as_deref(),
            Some("/mnt/af-peers/media-2/movies/tv/library")
        );
        // Never expose bare root, relative paths, traversal, or control characters.
        for bad in [
            "",
            "/",
            "///",
            "mnt/af-peers/media-2/movies",
            "/mnt/af-peers/../etc",
            "/mnt/af-peers\\movies",
            "/mnt/af-peers/movies\n",
        ] {
            assert_eq!(
                app_library_hint_path(bad),
                None,
                "unexpected hint for {bad:?}"
            );
        }
    }

    #[test]
    fn export_request_defaults_read_only_and_rejects_invalid_paths() {
        let ro = build_create_export_request(" /srv/media/movies/ ", false).unwrap();
        assert_eq!(
            serde_json::to_value(&ro).unwrap(),
            json!({ "path": "/srv/media/movies", "writable": false })
        );

        let rw = build_create_export_request("/srv/media/uploads", true).unwrap();
        assert_eq!(
            serde_json::to_value(&rw).unwrap(),
            json!({ "path": "/srv/media/uploads", "writable": true })
        );

        assert_eq!(
            build_create_export_request("", false).unwrap_err(),
            "Cluster.validationExportPathRequired"
        );
        assert_eq!(
            build_create_export_request("/", false).unwrap_err(),
            "Cluster.validationExportPathRequired"
        );
        assert_eq!(
            build_create_export_request("srv/media", false).unwrap_err(),
            "Cluster.validationExportPathRequired"
        );
        assert_eq!(
            build_create_export_request("/srv/../etc", false).unwrap_err(),
            "Cluster.validationExportPathInvalid"
        );
        assert_eq!(
            build_create_export_request("/srv/media\\bad", false).unwrap_err(),
            "Cluster.validationExportPathInvalid"
        );
    }

    #[test]
    fn mount_request_sends_only_export_id_and_writable_and_clamps_readonly_exports() {
        let ro_export = PeerExportView {
            id: "exp-ro".into(),
            link_id: "link-1".into(),
            path: "/srv/media/movies".into(),
            writable: false,
            squash_uid: None,
            squash_gid: None,
            created_at: "2026-11-24T00:00:00Z".into(),
        };
        let rw_export = PeerExportView {
            id: "exp-rw".into(),
            writable: true,
            path: "/srv/media/incoming".into(),
            ..ro_export.clone()
        };

        // Even if caller passes writable=true on a read-only remote export, clamp to false.
        let req_ro = build_create_mount_request(Some(&ro_export), true, &[]).unwrap();
        assert_eq!(
            serde_json::to_value(&req_ro).unwrap(),
            json!({ "export_id": "exp-ro", "writable": false })
        );

        // Writable remote export permits explicit opt-in.
        let req_rw = build_create_mount_request(Some(&rw_export), true, &[]).unwrap();
        assert_eq!(
            serde_json::to_value(&req_rw).unwrap(),
            json!({ "export_id": "exp-rw", "writable": true })
        );

        // Already mounted remote export is rejected locally.
        let existing_mount = PeerMountView {
            id: "mnt-1".into(),
            link_id: "link-1".into(),
            remote_path: "/srv/media/movies".into(),
            mount_path: "/mnt/af-peers/media-2/movies".into(),
            unit_name: "mnt-af\\x2dpeers-media\\x2d2-movies.mount".into(),
            writable: false,
            purpose: "media".into(),
            state: "mounted".into(),
            last_error: None,
        };
        assert_eq!(
            build_create_mount_request(Some(&ro_export), false, &[existing_mount]).unwrap_err(),
            "Cluster.storageAvailableAlreadyMountedNote"
        );
        assert_eq!(
            build_create_mount_request(None, false, &[]).unwrap_err(),
            "Cluster.validationMountExportRequired"
        );
    }

    #[test]
    fn degraded_mount_list_preserves_local_mounts_and_typed_exports_error() {
        let payload = json!({
            "mounts": [
                {
                    "id": "mnt-1",
                    "link_id": "link-1",
                    "remote_path": "/srv/media/movies",
                    "mount_path": "/mnt/af-peers/media-2/movies",
                    "unit_name": "mnt-af\\x2dpeers-media\\x2d2-movies.mount",
                    "writable": false,
                    "purpose": "media",
                    "state": "stopped_link_down",
                    "last_error": "WireGuard peer handshake expired"
                }
            ],
            "available_exports": [],
            "exports_error": {
                "code": "LINK_DOWN",
                "server": "media-2",
                "step": "list_remote_exports",
                "message": "Peer tunnel is unreachable",
                "action": "Confirm UDP 51821 connectivity and retry"
            }
        });
        let resp: PeerMountListResponse = serde_json::from_value(payload.clone()).unwrap();
        let mut modal = StorageModalState::default();
        modal.apply_mounts_loaded(resp);

        assert_eq!(modal.mounts.len(), 1);
        assert_eq!(modal.mounts[0].id, "mnt-1");
        assert!(modal.available_exports.is_empty());
        let err = modal.catalog_error.as_ref().expect("typed exports_error");
        assert_eq!(err.code(), Some("LINK_DOWN"));
        assert_eq!(err.server(), Some("media-2"));
        assert_eq!(err.step(), Some("list_remote_exports"));
        assert_eq!(err.message(), "Peer tunnel is unreachable");
        assert_eq!(
            err.action(),
            Some("Confirm UDP 51821 connectivity and retry")
        );
        assert_eq!(err.request_id(), None);

        // Header fallback populates catalog_error.request_id when exports_error omits it.
        let resp_no_rid: PeerMountListResponse = serde_json::from_value(payload.clone()).unwrap();
        modal.apply_mounts_loaded_with_request_id(resp_no_rid, Some("req-hdr-mounts-1"));
        assert_eq!(
            modal
                .catalog_error
                .as_ref()
                .and_then(PeerApiError::request_id),
            Some("req-hdr-mounts-1")
        );

        // Control-only envelope request_id falls back cleanly to the sanitized header ID.
        let mut control_only = payload.clone();
        control_only["exports_error"]["request_id"] = json!("\u{0000}\u{0007}");
        let resp_control: PeerMountListResponse = serde_json::from_value(control_only).unwrap();
        modal.apply_mounts_loaded_with_request_id(resp_control, Some("  req-hdr-clean-3  "));
        assert_eq!(
            modal
                .catalog_error
                .as_ref()
                .and_then(PeerApiError::request_id),
            Some("req-hdr-clean-3")
        );

        // Envelope request_id takes precedence over header fallback.
        let mut with_body_rid = payload;
        with_body_rid["exports_error"]["request_id"] = json!("req-env-mounts-2");
        let resp_with_rid: PeerMountListResponse = serde_json::from_value(with_body_rid).unwrap();
        modal.apply_mounts_loaded_with_request_id(resp_with_rid, Some("req-hdr-ignored"));
        assert_eq!(
            modal
                .catalog_error
                .as_ref()
                .and_then(PeerApiError::request_id),
            Some("req-env-mounts-2")
        );

        // Local mount removal works even while remote catalog listing failed.
        modal.apply_mount_removed("mnt-1");
        assert!(modal.mounts.is_empty());
    }

    #[test]
    fn modal_state_resets_write_opt_in_when_switching_remote_export_or_after_create() {
        let exp1 = PeerExportView {
            id: "exp-1".into(),
            path: "/srv/media/writable".into(),
            writable: true,
            ..Default::default()
        };
        let exp2 = PeerExportView {
            id: "exp-2".into(),
            path: "/srv/media/readonly".into(),
            writable: false,
            ..Default::default()
        };
        let mut modal = StorageModalState::default();
        modal.apply_mounts_loaded(PeerMountListResponse {
            mounts: vec![],
            available_exports: vec![exp1.clone(), exp2.clone()],
            exports_error: None,
        });
        assert_eq!(modal.selected_export_id, "exp-1");
        assert!(!modal.mount_writable);

        modal.mount_writable = true;
        modal.select_remote_export("exp-2".into());
        assert!(
            !modal.mount_writable,
            "switching remote exports must reset write opt-in"
        );

        modal.export_path = "/srv/media/tv".into();
        modal.export_writable = true;
        modal.apply_export_created(PeerExportView {
            id: "local-1".into(),
            path: "/srv/media/tv".into(),
            writable: true,
            ..Default::default()
        });
        assert!(modal.export_path.is_empty());
        assert!(!modal.export_writable);
        assert_eq!(modal.exports.len(), 1);
    }

    #[test]
    fn catalog_reselection_requires_write_opt_in_for_the_new_export() {
        let first = PeerExportView {
            id: "first".into(),
            path: "/srv/media/first".into(),
            writable: true,
            ..Default::default()
        };
        let second = PeerExportView {
            id: "second".into(),
            path: "/srv/media/second".into(),
            writable: true,
            ..Default::default()
        };
        let mut modal = StorageModalState::default();
        modal.apply_mounts_loaded(PeerMountListResponse {
            mounts: vec![],
            available_exports: vec![first, second.clone()],
            exports_error: None,
        });
        assert_eq!(modal.selected_export_id, "first");
        modal.mount_writable = true;

        modal.apply_mounts_loaded(PeerMountListResponse {
            mounts: vec![],
            available_exports: vec![second],
            exports_error: None,
        });
        assert_eq!(modal.selected_export_id, "second");
        assert!(!modal.mount_writable);
    }

    #[test]
    fn mount_state_presentation_and_high_latency_banner_cover_cuj5_and_degraded_states() {
        assert_eq!(
            mount_state_presentation("mounted", "active"),
            ("Cluster.storageMountStateMounted", "success")
        );
        assert_eq!(
            mount_state_presentation("stopped_link_down", "down"),
            ("Cluster.storageMountStateStoppedLinkDown", "danger")
        );
        assert_eq!(
            mount_state_presentation("stopped", "down"),
            ("Cluster.storageMountStateStoppedLinkDown", "danger")
        );
        assert_eq!(
            mount_state_presentation("stopped", "active"),
            ("Cluster.storageMountStateStopped", "warning")
        );
        assert_eq!(
            mount_state_presentation("stopped_sentinel", "active"),
            ("Cluster.storageMountStateStoppedSentinel", "danger")
        );
        assert_eq!(
            mount_state_presentation("error", "active"),
            ("Cluster.storageMountStateError", "danger")
        );

        let fast = PeerLinkView {
            rtt_ms: Some(4.2),
            high_latency: false,
            ..Default::default()
        };
        assert!(!is_peer_high_latency(&fast, 25.0));
        assert!(format_high_latency_banner("en", &fast, 25.0).is_none());

        let slow = PeerLinkView {
            rtt_ms: Some(42.6),
            high_latency: false,
            ..Default::default()
        };
        assert!(is_peer_high_latency(&slow, 25.0));
        let banner = format_high_latency_banner("en", &slow, 25.0).unwrap();
        assert!(banner.contains("42.6 ms"));
        assert!(banner.contains("25 ms"));
        assert!(banner.contains("NFS"));
    }

    #[test]
    fn local_fs_listing_parses_directories_and_rejects_traversal_children() {
        let listing = parse_local_fs_listing(
            "/srv/media",
            &json!({
                "current_path": "/srv/media",
                "parent_path": "/srv",
                "directories": ["tv", "movies", "..", "bad/name", "movies"]
            }),
        );
        assert_eq!(listing.current_path, "/srv/media");
        assert_eq!(listing.parent_path.as_deref(), Some("/srv"));
        assert_eq!(listing.directories, vec!["movies", "tv"]);

        assert_eq!(
            join_local_child_dir("/srv/media", "movies").unwrap(),
            "/srv/media/movies"
        );
        assert!(join_local_child_dir("/srv/media", "..").is_err());
        assert!(join_local_child_dir("/srv/media", "a/b").is_err());
        assert_eq!(initial_browser_path("/mnt/nas"), "/mnt/nas");
        assert_eq!(initial_browser_path(""), "/srv");
    }

    #[test]
    fn path_segments_break_only_after_separators_and_keep_the_text() {
        assert_eq!(
            path_segments("/mnt/af-peers/nova/library"),
            ["/mnt/", "af-peers/", "nova/", "library"]
        );
        assert_eq!(path_segments("/srv/media/"), ["/srv/", "media/"]);
        assert_eq!(path_segments("/"), ["/"]);
        assert_eq!(path_segments("relative/dir"), ["relative/", "dir"]);
        assert!(path_segments("").is_empty());
        for path in ["//srv//media", "/srv/My Films (4K)/x"] {
            assert_eq!(path_segments(path).concat(), path);
        }
    }

    #[test]
    fn compact_storage_tone_tracks_empty_healthy_warning_and_error_states() {
        assert_eq!(
            classify_mount_health("mounted", "active"),
            MountHealth::Healthy
        );
        assert!(classify_mount_health("mounted", "active").is_healthy());
        assert_eq!(classify_mount_health("mounted", "down"), MountHealth::Error);
        assert!(!classify_mount_health("mounted", "down").is_healthy());
        assert_eq!(
            classify_mount_health("stopped_link_down", "down"),
            MountHealth::Error
        );
        assert_eq!(
            classify_mount_health("mounting", "active"),
            MountHealth::Warning
        );
        assert!(!classify_mount_health("mounting", "active").is_healthy());
        assert_eq!(
            classify_mount_health("stopped", "active"),
            MountHealth::Warning
        );
        assert_eq!(classify_mount_health("stopped", "down"), MountHealth::Error);
        assert_eq!(
            classify_mount_health("unknown", "active"),
            MountHealth::Warning
        );

        let mut peer = PeerLinkView {
            id: "p-1".into(),
            state: "active".into(),
            rtt_ms: Some(8.0),
            ..Default::default()
        };
        assert_eq!(compact_storage_tone(&peer, 25.0), None);
        assert_eq!(compact_storage_status_suffix("en", &peer, 25.0), None);

        peer.exports.push(PeerExportView {
            id: "e-1".into(),
            path: "/srv/media".into(),
            ..Default::default()
        });
        assert_eq!(compact_storage_tone(&peer, 25.0), Some("ok"));
        assert_eq!(compact_storage_status_suffix("en", &peer, 25.0), None);

        peer.high_latency = true;
        assert_eq!(compact_storage_tone(&peer, 25.0), Some("warn"));
        assert_eq!(
            compact_storage_status_suffix("en", &peer, 25.0).as_deref(),
            Some("high latency")
        );

        peer.mounts.push(PeerMountView {
            id: "m-1".into(),
            state: "stopped_link_down".into(),
            ..Default::default()
        });
        assert_eq!(compact_storage_tone(&peer, 25.0), Some("bad"));
        assert_eq!(
            compact_storage_status_suffix("en", &peer, 25.0).as_deref(),
            Some("error")
        );

        peer.high_latency = false;
        peer.mounts[0].state = "mounting".into();
        assert_eq!(compact_storage_tone(&peer, 25.0), Some("warn"));
        assert_eq!(
            compact_storage_status_suffix("en", &peer, 25.0).as_deref(),
            Some("1 degraded")
        );

        peer.mounts[0].state = "mounted".into();
        assert_eq!(compact_storage_tone(&peer, 25.0), Some("ok"));
        assert_eq!(compact_storage_status_suffix("en", &peer, 25.0), None);

        // Mounted on a down peer is classified as Error on both card and strip.
        peer.state = "down".into();
        assert_eq!(compact_storage_tone(&peer, 25.0), Some("bad"));
        assert_eq!(
            compact_storage_status_suffix("en", &peer, 25.0).as_deref(),
            Some("error")
        );

        assert_eq!(format_storage_export_count("en", 0), "0 exports");
        assert_eq!(format_storage_export_count("en", 1), "1 export");
        assert_eq!(format_storage_export_count("en", 3), "3 exports");
        assert_eq!(format_storage_mount_count("en", 0), "0 mounts");
        assert_eq!(format_storage_mount_count("en", 1), "1 mount");
        assert_eq!(format_storage_mount_count("en", 2), "2 mounts");

        assert_eq!(format_compact_storage_summary("en", 0, 0), "None shared");
        assert_eq!(format_compact_storage_summary("en", 1, 0), "1 export");
        assert_eq!(format_compact_storage_summary("en", 0, 2), "2 mounts");
        assert_eq!(
            format_compact_storage_summary("en", 1, 1),
            "1 export · 1 mount"
        );
        assert_eq!(
            format_compact_storage_summary("en", 2, 1),
            "2 exports · 1 mount"
        );
    }

    #[test]
    fn split_template_with_mono_isolates_only_code_tokens() {
        assert_eq!(
            split_template_with_mono(
                "Remote writes mapped to UID {uid}, GID {gid}",
                &[("uid", "1000"), ("gid", "1000")],
            ),
            vec![
                ("Remote writes mapped to UID ".to_string(), false),
                ("1000".to_string(), true),
                (", GID ".to_string(), false),
                ("1000".to_string(), true),
            ]
        );
        assert_eq!(
            split_template_with_mono(
                "Granted by {creator} · Nov 5, 7:43 PM",
                &[("creator", "alex")],
            ),
            vec![
                ("Granted by ".to_string(), false),
                ("alex".to_string(), true),
                (" · Nov 5, 7:43 PM".to_string(), false),
            ]
        );
        assert_eq!(
            split_template_with_mono("Current folder: {path}", &[("path", "/srv/media")]),
            vec![
                ("Current folder: ".to_string(), false),
                ("/srv/media".to_string(), true),
            ]
        );
    }
}
