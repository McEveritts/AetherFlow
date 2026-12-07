//! Peer list projection, direction/access formatting, endpoint editing, and revocation consent.

use super::grants::GrantEditorModal;
use super::storage::{
    PeerDrawerStorage, PeerExportView, PeerMountView, PeerRowStorageSummary, StorageManagerModal,
};
use super::{
    copy_text_to_clipboard, format_countdown, peer_api_request, peer_endpoint_path,
    peer_revoke_path, CompletionScope, DialogGate, PeerApiError, PeerErrorAlert,
};
use crate::state::app;
use crate::tabs::l10n::{render_text_with_mono_tokens, tt, tt_with, ActionMenu, Drawer, Modal};
use af_web_core::i18n::{translate, translate_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessLevel {
    #[default]
    None,
    Read,
    Write,
}

impl AccessLevel {
    pub const fn allows_read(self) -> bool {
        matches!(self, Self::Read | Self::Write)
    }

    pub const fn allows_write(self) -> bool {
        matches!(self, Self::Write)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessMapView {
    pub services: AccessLevel,
    pub marketplace: AccessLevel,
    pub settings: AccessLevel,
    pub files: AccessLevel,
    pub users: AccessLevel,
    pub network: AccessLevel,
    pub updates: AccessLevel,
    pub transcoding: AccessLevel,
}

impl AccessMapView {
    pub const fn areas(&self) -> [(&'static str, AccessLevel); 8] {
        [
            ("Cluster.areaServices", self.services),
            ("Cluster.areaMarketplace", self.marketplace),
            ("Cluster.areaSettings", self.settings),
            ("Cluster.areaFiles", self.files),
            ("Cluster.areaUsers", self.users),
            ("Cluster.areaNetwork", self.network),
            ("Cluster.areaUpdates", self.updates),
            ("Cluster.areaTranscoding", self.transcoding),
        ]
    }

    pub const fn has_any_access(&self) -> bool {
        self.services.allows_read()
            || self.marketplace.allows_read()
            || self.settings.allows_read()
            || self.files.allows_read()
            || self.users.allows_read()
            || self.network.allows_read()
            || self.updates.allows_read()
            || self.transcoding.allows_read()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrantSummaryView {
    pub id: String,
    pub run_as_user_id: i64,
    pub access: AccessMapView,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkGrantsView {
    pub inbound: Option<GrantSummaryView>,
    pub outbound: Option<GrantSummaryView>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerIdentityView {
    pub wg_pubkey: String,
    pub tunnel_ip: String,
    pub wg_port: u16,
    pub listen_port: u16,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PairingWindowSummary {
    pub id: String,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PairingAttemptView {
    pub id: String,
    pub window_id: Option<String>,
    pub remote_name: Option<String>,
    pub remote_pubkey: Option<String>,
    pub remote_tunnel_ip: Option<String>,
    pub remote_endpoint: Option<String>,
    pub source_ip: Option<String>,
    pub status: String,
    pub comparison_code: Option<String>,
    pub expires_at: i64,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetectedEndpointView {
    pub interface: String,
    pub address: String,
    pub family: String,
    pub recommended: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerLinkView {
    pub id: String,
    pub name: String,
    pub wg_pubkey: String,
    pub tunnel_ip: String,
    pub endpoint: String,
    pub wg_port: u16,
    pub state: String,
    pub peer_version: Option<String>,
    pub peer_protocol: Option<i64>,
    pub capabilities: Vec<String>,
    pub compatibility: String,
    pub missing_capabilities: Vec<String>,
    pub rtt_ms: Option<f64>,
    pub high_latency: bool,
    pub last_ok_at: Option<String>,
    pub last_error: Option<String>,
    pub consecutive_failures: i64,
    pub pending_attempt_id: Option<String>,
    pub pending_expires_at: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
    pub grants: LinkGrantsView,
    pub exports: Vec<PeerExportView>,
    pub mounts: Vec<PeerMountView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeersSnapshot {
    pub identity: Option<PeerIdentityView>,
    pub peer_protocol: i64,
    pub capabilities: Vec<String>,
    pub rtt_warn_ms: f64,
    pub peers: Vec<PeerLinkView>,
    pub pairing_windows: Vec<PairingWindowSummary>,
    pub pairing_attempts: Vec<PairingAttemptView>,
    pub detected_endpoints: Vec<DetectedEndpointView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateEndpointRequest {
    pub endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wg_port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateEndpointResponse {
    pub peer: PeerLinkView,
    pub updated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokePeerResponse {
    pub revoked: bool,
    pub link_id: String,
    pub name: String,
    pub notice_delivered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevokeMode {
    ActiveOrDown,
    Pending,
    AlreadyRevoked,
}

pub fn is_unlinked_empty_state(snapshot: &PeersSnapshot) -> bool {
    snapshot.identity.is_none()
        && snapshot.peers.is_empty()
        && snapshot.pairing_windows.is_empty()
        && snapshot.pairing_attempts.is_empty()
}

pub fn endpoint_display(endpoint: &str, wg_port: u16) -> String {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]:{wg_port}")
    } else {
        format!("{trimmed}:{wg_port}")
    }
}

pub fn status_presentation(state: &str) -> (&'static str, &'static str) {
    match state {
        "active" => ("Cluster.statusHealthy", "success"),
        "pending" => ("Cluster.statusPending", "warning"),
        "down" => ("Cluster.statusDown", "danger"),
        "revoked" => ("Cluster.statusRevoked", "danger"),
        _ => ("Unknown", "muted"),
    }
}

/// The peer card chip. A healthy link whose card also shows the high-latency note must not
/// read green "healthy" next to amber values.
pub fn peer_card_status(state: &str, high_latency: bool) -> (&'static str, &'static str) {
    if state == "active" && high_latency {
        ("Cluster.statusHighLatency", "warning")
    } else {
        status_presentation(state)
    }
}

pub fn compatibility_presentation(compatibility: &str) -> (&'static str, &'static str) {
    match compatibility {
        "compatible" => ("Cluster.compatCompatible", "success"),
        "limited" => ("Cluster.compatLimited", "warning"),
        "incompatible" => ("Cluster.compatIncompatible", "danger"),
        _ => ("Unknown", "muted"),
    }
}

pub fn compatibility_guidance(locale: &str, peer: &PeerLinkView) -> Option<String> {
    match peer.compatibility.as_str() {
        "limited" => {
            if peer.missing_capabilities.is_empty() {
                Some(translate_with(
                    locale,
                    "Cluster.compatLimitedGeneric",
                    &[("peer", &peer.name)],
                ))
            } else {
                let caps = peer.missing_capabilities.join(", ");
                Some(translate_with(
                    locale,
                    "Cluster.compatLimitedHint",
                    &[("peer", &peer.name), ("caps", &caps)],
                ))
            }
        }
        "incompatible" => Some(translate_with(
            locale,
            "Cluster.compatIncompatibleHint",
            &[("peer", &peer.name)],
        )),
        _ => None,
    }
}

pub fn format_rtt(locale: &str, rtt_ms: Option<f64>) -> String {
    match rtt_ms {
        Some(value) if value.is_finite() && value >= 0.0 => format!("{value:.1} ms"),
        _ => translate(locale, "Not reported"),
    }
}

pub fn format_version(locale: &str, version: Option<&str>, protocol: Option<i64>) -> String {
    let clean_version = version.map(str::trim).filter(|text| !text.is_empty());
    match (clean_version, protocol) {
        (Some(ver), Some(proto)) => translate_with(
            locale,
            "Cluster.versionWithProtocol",
            &[("version", ver), ("protocol", &proto.to_string())],
        ),
        (Some(ver), None) => ver.to_string(),
        (None, Some(proto)) => translate_with(
            locale,
            "Cluster.protocolOnly",
            &[("protocol", &proto.to_string())],
        ),
        (None, None) => translate(locale, "Not reported"),
    }
}

pub fn summarize_access_map(locale: &str, access: &AccessMapView) -> String {
    let areas = access.areas();
    if areas.iter().all(|(_, level)| level.allows_write()) {
        return translate(locale, "Cluster.accessReadWriteAll");
    }
    if areas.iter().all(|(_, level)| *level == AccessLevel::Read) {
        return translate(locale, "Cluster.accessReadOnlyAll");
    }
    let write_areas: Vec<String> = areas
        .iter()
        .filter(|(_, level)| level.allows_write())
        .map(|(key, _)| translate(locale, key))
        .collect();
    let read_areas: Vec<String> = areas
        .iter()
        .filter(|(_, level)| *level == AccessLevel::Read)
        .map(|(key, _)| translate(locale, key))
        .collect();
    match (write_areas.is_empty(), read_areas.is_empty()) {
        (true, true) => translate(locale, "Cluster.accessNone"),
        (false, true) => translate_with(
            locale,
            "Cluster.accessReadWriteAreas",
            &[("areas", &write_areas.join(", "))],
        ),
        (true, false) => translate_with(
            locale,
            "Cluster.accessReadOnlyAreas",
            &[("areas", &read_areas.join(", "))],
        ),
        (false, false) => translate_with(
            locale,
            "Cluster.accessMixedAreas",
            &[
                ("write", &write_areas.join(", ")),
                ("read", &read_areas.join(", ")),
            ],
        ),
    }
}

/// Expresses link direction in plain language using the actual API grant contract:
/// links are bidirectional WireGuard tunnels while management access is granted separately
/// in each direction (`grants.inbound` = peer can manage this server, `grants.outbound` = this
/// server can manage peer).
pub fn direction_summary_for_grants(
    locale: &str,
    peer_name: &str,
    grants: &LinkGrantsView,
) -> String {
    let outbound = grants
        .outbound
        .as_ref()
        .filter(|grant| grant.access.has_any_access())
        .map(|grant| summarize_access_map(locale, &grant.access));
    let inbound = grants
        .inbound
        .as_ref()
        .filter(|grant| grant.access.has_any_access())
        .map(|grant| summarize_access_map(locale, &grant.access));

    match (outbound, inbound) {
        (Some(out_sum), Some(in_sum)) => translate_with(
            locale,
            "Cluster.directionTwoWay",
            &[
                ("peer", peer_name),
                ("outbound", &out_sum),
                ("inbound", &in_sum),
            ],
        ),
        (Some(out_sum), None) => translate_with(
            locale,
            "Cluster.directionOutboundOnly",
            &[("peer", peer_name), ("outbound", &out_sum)],
        ),
        (None, Some(in_sum)) => translate_with(
            locale,
            "Cluster.directionInboundOnly",
            &[("peer", peer_name), ("inbound", &in_sum)],
        ),
        (None, None) => translate(locale, "Cluster.directionBidirectionalNoGrants"),
    }
}

pub fn direction_summary(locale: &str, peer: &PeerLinkView) -> String {
    let has_access = |grant: &Option<GrantSummaryView>| {
        grant
            .as_ref()
            .is_some_and(|grant| grant.access.has_any_access())
    };
    translate(
        locale,
        match (
            has_access(&peer.grants.outbound),
            has_access(&peer.grants.inbound),
        ) {
            (true, true) => "Cluster.shortTwoWay",
            (true, false) => "Cluster.shortOutbound",
            (false, true) => "Cluster.shortInbound",
            (false, false) => "Cluster.accessNoGrants",
        },
    )
}

pub fn access_summary(locale: &str, peer: &PeerLinkView) -> String {
    let mut parts = Vec::new();
    if let Some(grant) = peer
        .grants
        .outbound
        .as_ref()
        .filter(|grant| grant.access.has_any_access())
    {
        parts.push(translate_with(
            locale,
            "Cluster.accessOutboundLabel",
            &[
                ("peer", &peer.name),
                ("summary", &summarize_access_map(locale, &grant.access)),
            ],
        ));
    }
    if let Some(grant) = peer
        .grants
        .inbound
        .as_ref()
        .filter(|grant| grant.access.has_any_access())
    {
        parts.push(translate_with(
            locale,
            "Cluster.accessInboundLabel",
            &[
                ("peer", &peer.name),
                ("summary", &summarize_access_map(locale, &grant.access)),
            ],
        ));
    }
    if parts.is_empty() {
        translate(locale, "Cluster.accessNoGrants")
    } else {
        parts.join(" · ")
    }
}

pub fn can_edit_endpoint(state: &str) -> bool {
    state != "revoked"
}

pub(super) fn supports_grant_delivery(peer: &PeerLinkView) -> bool {
    peer.compatibility != "incompatible"
        && !peer.missing_capabilities.iter().any(|cap| cap == "grants")
}

pub fn can_manage_grants(peer: &PeerLinkView) -> bool {
    let has_grant = peer.grants.inbound.is_some() || peer.grants.outbound.is_some();
    match peer.state.as_str() {
        "active" => supports_grant_delivery(peer) || has_grant,
        "down" => has_grant,
        _ => false,
    }
}

pub(super) fn supports_storage_catalog(peer: &PeerLinkView) -> bool {
    peer.compatibility != "incompatible"
        && !peer
            .missing_capabilities
            .iter()
            .any(|cap| cap.eq_ignore_ascii_case("storage"))
}

pub(super) fn supports_transcode(peer: &PeerLinkView) -> bool {
    peer.compatibility != "incompatible"
        && !peer
            .missing_capabilities
            .iter()
            .any(|cap| cap.eq_ignore_ascii_case("transcode"))
        && (peer.capabilities.is_empty()
            || peer
                .capabilities
                .iter()
                .any(|cap| cap.eq_ignore_ascii_case("transcode")))
}

pub fn can_manage_storage(peer: &PeerLinkView) -> bool {
    let has_storage = !peer.exports.is_empty() || !peer.mounts.is_empty();
    match peer.state.as_str() {
        "active" => supports_storage_catalog(peer) || has_storage,
        "down" => has_storage,
        _ => false,
    }
}

pub fn revoke_dialog_mode(state: &str) -> RevokeMode {
    match state {
        "pending" => RevokeMode::Pending,
        "revoked" => RevokeMode::AlreadyRevoked,
        _ => RevokeMode::ActiveOrDown,
    }
}

pub fn revoke_consequence_keys(mode: RevokeMode) -> &'static [&'static str] {
    match mode {
        RevokeMode::ActiveOrDown => &[
            "Cluster.revokeEffect1",
            "Cluster.revokeEffect2",
            "Cluster.revokeEffect3",
            "Cluster.revokeEffect4",
        ],
        RevokeMode::Pending => &[
            "Cluster.revokePendingEffect1",
            "Cluster.revokePendingEffect2",
        ],
        RevokeMode::AlreadyRevoked => &[
            "Cluster.revokeAlreadyEffect1",
            "Cluster.revokeAlreadyEffect2",
        ],
    }
}

pub fn build_update_endpoint_request(
    endpoint: &str,
    port_input: &str,
) -> Result<UpdateEndpointRequest, &'static str> {
    let trimmed_endpoint = endpoint.trim();
    if trimmed_endpoint.is_empty()
        || trimmed_endpoint
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("Cluster.validationEndpointRequired");
    }
    let trimmed_port = port_input.trim();
    let wg_port = if trimmed_port.is_empty() {
        None
    } else {
        let port = trimmed_port
            .parse::<u16>()
            .ok()
            .filter(|&port| port > 0)
            .ok_or("Cluster.validationPortInvalid")?;
        Some(port)
    };
    Ok(UpdateEndpointRequest {
        endpoint: trimmed_endpoint.to_string(),
        wg_port,
    })
}

pub(crate) fn v2_tone(legacy_tone: &str) -> &'static str {
    match legacy_tone {
        "success" | "ok" => "ok",
        "warning" | "warn" => "warn",
        "danger" | "bad" => "bad",
        "accent" => "accent",
        _ => "idle",
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

pub fn compact_direction_summary(locale: &str, peer: &PeerLinkView) -> String {
    let has_access = |grant: &Option<GrantSummaryView>| {
        grant
            .as_ref()
            .is_some_and(|grant| grant.access.has_any_access())
    };
    translate(
        locale,
        match (
            has_access(&peer.grants.outbound),
            has_access(&peer.grants.inbound),
        ) {
            (true, true) => "Cluster.managementTwoWay",
            (true, false) => "Cluster.managementOutbound",
            (false, true) => "Cluster.managementInbound",
            (false, false) => "Cluster.managementNone",
        },
    )
}

fn summarize_access_compact(locale: &str, access: &AccessMapView) -> String {
    let areas = access.areas();
    if areas.iter().all(|(_, level)| level.allows_write()) {
        return translate(locale, "Cluster.accessCompactReadWriteAll");
    }
    if areas.iter().all(|(_, level)| *level == AccessLevel::Read) {
        return translate(locale, "Cluster.accessCompactReadOnlyAll");
    }
    let write_areas: Vec<String> = areas
        .iter()
        .filter(|(_, level)| level.allows_write())
        .map(|(key, _)| capitalize_first(&translate(locale, key)))
        .collect();
    let read_areas: Vec<String> = areas
        .iter()
        .filter(|(_, level)| *level == AccessLevel::Read)
        .map(|(key, _)| capitalize_first(&translate(locale, key)))
        .collect();
    match (write_areas.len(), read_areas.len()) {
        (0, 0) => translate(locale, "Cluster.managementNone"),
        (1, 0) => translate_with(
            locale,
            "Cluster.accessCompactSingleWrite",
            &[("area", &write_areas[0])],
        ),
        (w, 0) => translate_with(
            locale,
            "Cluster.accessCompactMultiWrite",
            &[("count", &w.to_string())],
        ),
        (0, 1) => translate_with(
            locale,
            "Cluster.accessCompactSingleRead",
            &[("area", &read_areas[0])],
        ),
        (0, r) => translate_with(
            locale,
            "Cluster.accessCompactMultiRead",
            &[("count", &r.to_string())],
        ),
        (w, r) => translate_with(
            locale,
            "Cluster.accessCompactMixed",
            &[("write", &w.to_string()), ("read", &r.to_string())],
        ),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructuredAccessDetail {
    ReadWriteAll,
    ReadOnlyAll,
    Buckets {
        write_areas: Vec<String>,
        read_areas: Vec<String>,
    },
}

pub fn structured_access_detail(
    locale: &str,
    access: &AccessMapView,
) -> Option<StructuredAccessDetail> {
    if !access.has_any_access() {
        return None;
    }
    let areas = access.areas();
    if areas.iter().all(|(_, level)| level.allows_write()) {
        return Some(StructuredAccessDetail::ReadWriteAll);
    }
    if areas.iter().all(|(_, level)| *level == AccessLevel::Read) {
        return Some(StructuredAccessDetail::ReadOnlyAll);
    }
    let write_areas: Vec<String> = areas
        .iter()
        .filter(|(_, level)| level.allows_write())
        .map(|(key, _)| translate(locale, key))
        .collect();
    let read_areas: Vec<String> = areas
        .iter()
        .filter(|(_, level)| *level == AccessLevel::Read)
        .map(|(key, _)| translate(locale, key))
        .collect();
    Some(StructuredAccessDetail::Buckets {
        write_areas,
        read_areas,
    })
}

pub fn compact_access_summary(locale: &str, peer: &PeerLinkView) -> String {
    let outbound = peer
        .grants
        .outbound
        .as_ref()
        .filter(|grant| grant.access.has_any_access())
        .map(|grant| summarize_access_compact(locale, &grant.access));
    let inbound = peer
        .grants
        .inbound
        .as_ref()
        .filter(|grant| grant.access.has_any_access())
        .map(|grant| summarize_access_compact(locale, &grant.access));
    match (outbound, inbound) {
        (Some(out_text), Some(in_text)) => translate_with(
            locale,
            "Cluster.accessCompactTwoWay",
            &[("outbound", &out_text), ("inbound", &in_text)],
        ),
        (Some(out_text), None) => out_text,
        (None, Some(in_text)) => in_text,
        (None, None) => translate(locale, "Cluster.managementNone"),
    }
}

#[component]
pub fn PeerListSection(
    peers: Signal<Vec<PeerLinkView>>,
    rtt_warn_ms: Signal<f64>,
    now_secs: RwSignal<i64>,
    loaded: Signal<bool>,
    on_refresh: Callback<()>,
    #[prop(optional)] on_pair: Option<Callback<()>>,
) -> impl IntoView {
    let context = app();
    let edit_target = RwSignal::new(None::<PeerLinkView>);
    let edit_open = RwSignal::new(false);
    let grant_target = RwSignal::new(None::<PeerLinkView>);
    let grant_open = RwSignal::new(false);
    let storage_target = RwSignal::new(None::<PeerLinkView>);
    let storage_open = RwSignal::new(false);
    let revoke_target = RwSignal::new(None::<PeerLinkView>);
    let revoke_open = RwSignal::new(false);
    let detail_target = RwSignal::new(None::<PeerLinkView>);
    let detail_open = RwSignal::new(false);

    Effect::new(move |_| {
        let latest = peers.get();
        if let Some(selected) = detail_target.get_untracked() {
            if let Some(updated) = latest.iter().find(|p| p.id == selected.id).cloned() {
                detail_target.set(Some(updated));
            } else {
                detail_open.set(false);
                detail_target.set(None);
            }
        }
        if let Some(selected) = grant_target.get_untracked() {
            let updated = latest
                .iter()
                .find(|peer| {
                    peer.id == selected.id && matches!(peer.state.as_str(), "active" | "down")
                })
                .cloned();
            if updated.is_none() {
                grant_open.set(false);
            }
            grant_target.set(updated);
        }
        if let Some(selected) = storage_target.get_untracked() {
            let updated = latest
                .iter()
                .find(|peer| {
                    peer.id == selected.id && matches!(peer.state.as_str(), "active" | "down")
                })
                .cloned();
            if updated.is_none() {
                storage_open.set(false);
            }
            storage_target.set(updated);
        }
    });

    let peer_ids = Memo::new(move |_| {
        peers.with(|list| list.iter().map(|peer| peer.id.clone()).collect::<Vec<_>>())
    });
    let on_inspect = Callback::new(move |peer: PeerLinkView| {
        detail_target.set(Some(peer));
        detail_open.set(true);
    });
    let on_manage_grants = Callback::new(move |peer: PeerLinkView| {
        grant_target.set(Some(peer));
        grant_open.set(true);
    });
    let on_manage_storage = Callback::new(move |peer: PeerLinkView| {
        storage_target.set(Some(peer));
        storage_open.set(true);
    });
    let on_edit = Callback::new(move |peer: PeerLinkView| {
        edit_target.set(Some(peer));
        edit_open.set(true);
    });
    let on_revoke = Callback::new(move |peer: PeerLinkView| {
        revoke_target.set(Some(peer));
        revoke_open.set(true);
    });

    view! {
        <div class="af-v2-section min-w-0 max-w-full">
            <Show
                when=move || !peers.with(Vec::is_empty)
                fallback=move || {
                    view! {
                        <Show when=move || loaded.get()>
                            <div class="af-v2-panel af-v2-empty">
                                <h3 class="af-v2-empty-title">
                                    {move || tt(context, "Cluster.emptyTitle")}
                                </h3>
                                <p class="af-v2-empty-desc">
                                    {move || tt(context, "Cluster.emptyDescription")}
                                </p>
                                {on_pair.map(|pair_cb| {
                                    view! {
                                        <div class="af-v2-empty-actions">
                                            <button
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm"
                                                on:click=move |_| pair_cb.run(())
                                            >
                                                <Icon name=IconName::Link />
                                                <span>{move || tt(context, "Cluster.emptyPairAction")}</span>
                                            </button>
                                        </div>
                                    }
                                })}
                            </div>
                        </Show>
                    }
                }
            >
                <div
                    role="list"
                    aria-label=move || tt(context, "Cluster.peerListLabel")
                    class="af-cluster-peers min-w-0"
                >
                    <For
                        each=move || peer_ids.get()
                        key=|id| id.clone()
                        children=move |peer_id| {
                            view! {
                                <PeerRowCard
                                    peer_id=peer_id
                                    peers=peers
                                    rtt_warn_ms=rtt_warn_ms
                                    now_secs=now_secs
                                    on_inspect=on_inspect
                                    on_manage_grants=on_manage_grants
                                    on_manage_storage=on_manage_storage
                                    on_edit=on_edit
                                    on_revoke=on_revoke
                                />
                            }
                        }
                    />
                </div>
            </Show>

            <GrantEditorModal
                open=grant_open
                target=grant_target
                on_refresh=on_refresh
            />
            <StorageManagerModal
                open=storage_open
                target=storage_target
                rtt_warn_ms=rtt_warn_ms
                on_refresh=on_refresh
            />
            <EditEndpointModal
                open=edit_open
                target=edit_target
                on_refresh=on_refresh
            />
            <RevokeLinkModal
                open=revoke_open
                target=revoke_target
                on_refresh=on_refresh
            />
            <PeerDetailsDrawer
                open=detail_open
                target=detail_target
                now_secs=now_secs
            />
        </div>
    }
}

fn render_access_detail_row(
    context: crate::state::AppContext,
    dir_key: &'static str,
    detail: StructuredAccessDetail,
) -> impl IntoView {
    view! {
        <div class="af-cluster-access-row">
            <span class="af-cluster-access-dir">{tt(context, dir_key)}</span>
            <span class="af-cluster-access-entries">
                {match detail {
                    StructuredAccessDetail::ReadWriteAll => view! {
                        <span class="af-cluster-access-entry">
                            <span class="af-cluster-access-term">
                                {tt(context, "Cluster.accessReadWriteAll")}
                            </span>
                        </span>
                    }
                    .into_any(),
                    StructuredAccessDetail::ReadOnlyAll => view! {
                        <span class="af-cluster-access-entry">
                            <span class="af-cluster-access-term">
                                {tt(context, "Cluster.accessReadOnlyAll")}
                            </span>
                        </span>
                    }
                    .into_any(),
                    StructuredAccessDetail::Buckets {
                        write_areas,
                        read_areas,
                    } => {
                        let write_entry = (!write_areas.is_empty()).then(|| {
                            let areas_text = write_areas.join(", ");
                            view! {
                                <span class="af-cluster-access-entry">
                                    <span class="af-cluster-access-term">
                                        {tt(context, "Cluster.accessTermReadWrite")}
                                        ":"
                                    </span>
                                    " "
                                    <span class="af-cluster-access-areas">{areas_text}</span>
                                </span>
                            }
                        });
                        let read_entry = (!read_areas.is_empty()).then(|| {
                            let areas_text = read_areas.join(", ");
                            view! {
                                <span class="af-cluster-access-entry">
                                    <span class="af-cluster-access-term">
                                        {tt(context, "Cluster.grantLevelRead")}
                                        ":"
                                    </span>
                                    " "
                                    <span class="af-cluster-access-areas">{areas_text}</span>
                                </span>
                            }
                        });
                        view! {
                            {write_entry}
                            {read_entry}
                        }
                        .into_any()
                    }
                }}
            </span>
        </div>
    }
}

#[component]
fn PeerRowCard(
    peer_id: String,
    peers: Signal<Vec<PeerLinkView>>,
    rtt_warn_ms: Signal<f64>,
    now_secs: RwSignal<i64>,
    on_inspect: Callback<PeerLinkView>,
    on_manage_grants: Callback<PeerLinkView>,
    on_manage_storage: Callback<PeerLinkView>,
    on_edit: Callback<PeerLinkView>,
    on_revoke: Callback<PeerLinkView>,
) -> impl IntoView {
    let context = app();
    let details_open = RwSignal::new(false);
    let details_id = StoredValue::new(format!("peer-details-{peer_id}"));
    let peer_id = StoredValue::new(peer_id);
    let peer = Memo::new(move |_| {
        peer_id.with_value(|id| peers.with(|list| list.iter().find(|p| p.id == *id).cloned()))
    });
    let status_badge = Memo::new(move |_| {
        peer.with(|p| {
            p.as_ref()
                .map(|p| peer_card_status(&p.state, p.high_latency))
                .unwrap_or(("Unknown", "muted"))
        })
    });
    let compat_badge = Memo::new(move |_| {
        peer.with(|p| {
            p.as_ref()
                .map(|p| compatibility_presentation(&p.compatibility))
                .unwrap_or(("Unknown", "muted"))
        })
    });
    let grants_manageable =
        Memo::new(move |_| peer.with(|p| p.as_ref().is_some_and(can_manage_grants)));
    let storage_manageable =
        Memo::new(move |_| peer.with(|p| p.as_ref().is_some_and(can_manage_storage)));
    let editable =
        Memo::new(move |_| peer.with(|p| p.as_ref().is_some_and(|p| can_edit_endpoint(&p.state))));
    let revoke_mode = Memo::new(move |_| {
        peer.with(|p| {
            p.as_ref()
                .map(|p| revoke_dialog_mode(&p.state))
                .unwrap_or(RevokeMode::ActiveOrDown)
        })
    });
    let pending_expires = Memo::new(move |_| {
        peer.with(|p| {
            p.as_ref()
                .and_then(|p| p.pending_expires_at.filter(|_| p.state == "pending"))
        })
    });
    let is_high_latency =
        Memo::new(move |_| peer.with(|p| p.as_ref().is_some_and(|p| p.high_latency)));

    view! {
        <article
            role="listitem"
            class="af-v2-card af-cluster-peer"
        >
            <div class="af-cluster-peer-main">
                <div class="af-cluster-peer-who">
                    <div class="af-cluster-peer-name">
                        // The name and state chip stay on one line (the name truncates);
                        // only the extra compatibility chip may wrap below them.
                        <div class="af-cluster-peer-idline">
                            <h3
                                class="af-cluster-peer-title"
                                title=move || {
                                    peer.with(|p| p.as_ref().map(|p| p.name.clone()).unwrap_or_default())
                                }
                            >
                                {move || {
                                    peer.with(|p| p.as_ref().map(|p| p.name.clone()).unwrap_or_default())
                                }}
                            </h3>
                            {move || {
                                let (label, tone) = status_badge.get();
                                let tone_v2 = v2_tone(tone);
                                view! {
                                    <span class="af-v2-chip af-cluster-status-chip" data-tone=tone_v2>
                                        <span class="af-v2-dot" data-tone=tone_v2 aria-hidden="true"></span>
                                        <span>{tt(context, label)}</span>
                                    </span>
                                }
                            }}
                        </div>
                        {move || {
                            let (label, tone) = compat_badge.get();
                            let tone_v2 = v2_tone(tone);
                            peer.with(|p| p.as_ref().is_some_and(|p| p.compatibility != "compatible"))
                                .then(|| {
                                    view! {
                                        <span
                                            class="af-v2-chip af-cluster-status-chip"
                                            data-tone=tone_v2
                                        >
                                            {tt(context, label)}
                                        </span>
                                    }
                                })
                        }}
                    </div>
                    <p class="af-v2-mono af-cluster-peer-ep">
                        <span class="af-cluster-ep-part">
                            {move || {
                                peer.with(|p| {
                                    p.as_ref()
                                        .map(|p| endpoint_display(&p.endpoint, p.wg_port))
                                        .unwrap_or_default()
                                })
                            }}
                        </span>
                        <span class="af-cluster-ep-part">
                            {move || {
                                peer.with(|p| {
                                    p.as_ref().map(|p| p.tunnel_ip.clone()).unwrap_or_default()
                                })
                            }}
                        </span>
                    </p>
                    {move || {
                        pending_expires.get().map(|exp| {
                            view! {
                                <p
                                    aria-live="off"
                                    class="af-v2-mono af-cluster-peer-pending"
                                >
                                    {move || {
                                        let loc = crate::tabs::l10n::locale(context);
                                        format_countdown(&loc, exp, now_secs.get()).0
                                    }}
                                </p>
                            }
                        })
                    }}
                </div>

                <div class="af-cluster-peer-facts">
                    <dl class="af-cluster-peer-kv">
                        <dt class="af-cluster-peer-fl">
                            {move || tt(context, "Cluster.colManagement")}
                        </dt>
                        <dd class="af-cluster-peer-fv">
                            <span
                                class="af-cluster-peer-fv-text"
                                title=move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    peer.with(|p| {
                                        p.as_ref()
                                            .map(|p| compact_direction_summary(&locale, p))
                                            .unwrap_or_default()
                                    })
                                }
                            >
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    peer.with(|p| {
                                        p.as_ref()
                                            .map(|p| compact_direction_summary(&locale, p))
                                            .unwrap_or_default()
                                    })
                                }}
                            </span>
                        </dd>
                    </dl>

                    <dl
                        class="af-cluster-peer-kv"
                        class:af-cluster-peer-keep=move || is_high_latency.get()
                    >
                        <dt class="af-cluster-peer-fl">
                            {move || tt(context, "Cluster.colRoundTrip")}
                        </dt>
                        <dd
                            class="af-cluster-peer-fv af-cluster-peer-rtt tabular-nums"
                            data-tone=move || is_high_latency.get().then_some("warn")
                        >
                            <span class="af-cluster-rtt-line">
                                <Show when=move || is_high_latency.get()>
                                    <Icon name=IconName::TriangleAlert class="af-cluster-rtt-icon" />
                                </Show>
                                <span>
                                    {move || {
                                        let locale = crate::tabs::l10n::locale(context);
                                        peer.with(|p| {
                                            p.as_ref()
                                                .map(|p| format_rtt(&locale, p.rtt_ms))
                                                .unwrap_or_default()
                                        })
                                    }}
                                </span>
                            </span>
                            {move || {
                                is_high_latency.get().then(|| {
                                    let full_warning = move || {
                                        let threshold = format!("{:.0}", rtt_warn_ms.get());
                                        tt_with(
                                            context,
                                            "Cluster.highLatencyWarning",
                                            &[("threshold", &threshold)],
                                        )
                                    };
                                    let short_warning = move || {
                                        let threshold = format!("{:.0}", rtt_warn_ms.get());
                                        tt_with(
                                            context,
                                            "Cluster.highLatencyShort",
                                            &[("threshold", &threshold)],
                                        )
                                    };
                                    view! {
                                        <span class="af-cluster-rtt-sep" aria-hidden="true">
                                            "·"
                                        </span>
                                        <span class="af-cluster-rtt-warn" title=full_warning>
                                            <span aria-hidden="true">{short_warning}</span>
                                            <span class="sr-only">{full_warning}</span>
                                        </span>
                                    }
                                })
                            }}
                        </dd>
                    </dl>

                    <dl class="af-cluster-peer-kv">
                        <dt class="af-cluster-peer-fl">
                            {move || tt(context, "Storage")}
                        </dt>
                        <dd class="af-cluster-peer-fv">
                            <PeerRowStorageSummary
                                peer=peer
                                rtt_warn_ms=rtt_warn_ms
                                compact=true
                            />
                        </dd>
                    </dl>

                    <dl class="af-cluster-peer-kv">
                        <dt class="af-cluster-peer-fl">
                            {move || tt(context, "Cluster.colAccess")}
                        </dt>
                        <dd
                            class="af-cluster-peer-fv af-cluster-peer-access"
                            title=move || {
                                let locale = crate::tabs::l10n::locale(context);
                                peer.with(|p| {
                                    p.as_ref()
                                        .map(|p| access_summary(&locale, p))
                                        .unwrap_or_default()
                                })
                            }
                        >
                            <span class="af-cluster-peer-fv-text">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    peer.with(|p| {
                                        p.as_ref()
                                            .map(|p| compact_access_summary(&locale, p))
                                            .unwrap_or_default()
                                    })
                                }}
                            </span>
                        </dd>
                    </dl>
                </div>

                <div class="af-cluster-peer-acts">
                    <Show when=move || peer.with(Option::is_some)>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--xs"
                            data-testid=move || format!("peer-manage-{}", peer_id.get_value())
                            data-active=move || {
                                peer_id.with_value(|id| {
                                    (context.active_server_id.get().as_deref() == Some(id.as_str()))
                                        .to_string()
                                })
                            }
                            disabled=move || {
                                let is_active = peer_id.with_value(|id| {
                                    context.active_server_id.get().as_deref() == Some(id.as_str())
                                });
                                let eligible = peer.with(|p| {
                                    p.as_ref().is_some_and(|p| {
                                        crate::state::peer_switch_eligibility(p).is_ok()
                                    })
                                });
                                is_active || !eligible
                            }
                            title=move || {
                                peer.with(|p| {
                                    match p.as_ref().map(crate::state::peer_switch_eligibility) {
                                        Some(Err(key)) => tt(context, key),
                                        _ => String::new(),
                                    }
                                })
                            }
                            on:click=move |_| {
                                let _ = context.select_server(Some(peer_id.get_value()));
                            }
                        >
                            {move || {
                                let is_active = peer_id.with_value(|id| {
                                    context.active_server_id.get().as_deref() == Some(id.as_str())
                                });
                                if is_active {
                                    tt(context, "PeerSwitch.currentlyManaging")
                                } else {
                                    tt(context, "PeerSwitch.manageServer")
                                }
                            }}
                        </button>
                    </Show>
                    <ActionMenu label=Signal::derive(move || {
                        let name = peer.with(|p| {
                            p.as_ref().map(|p| p.name.clone()).unwrap_or_default()
                        });
                        tt_with(context, "More actions for {name}", &[("name", &name)])
                    })>
                        <button
                            type="button"
                            class="af-btn"
                            aria-label=move || {
                                let name = peer.with(|p| {
                                    p.as_ref().map(|p| p.name.clone()).unwrap_or_default()
                                });
                                tt_with(context, "Cluster.inspectPeerAria", &[("peer", &name)])
                            }
                            on:click=move |_| {
                                if let Some(current) = peer.get_untracked() {
                                    on_inspect.run(current);
                                }
                            }
                        >
                            <Icon name=IconName::Eye />
                            <span>{move || tt(context, "Cluster.inspectPeer")}</span>
                        </button>
                        <Show when=move || grants_manageable.get()>
                            <button
                                type="button"
                                class="af-btn"
                                aria-label=move || {
                                    let name = peer.with(|p| {
                                        p.as_ref().map(|p| p.name.clone()).unwrap_or_default()
                                    });
                                    tt_with(context, "Cluster.manageGrantsAria", &[("peer", &name)])
                                }
                                on:click=move |_| {
                                    if let Some(current) = peer.get_untracked() {
                                        on_manage_grants.run(current);
                                    }
                                }
                            >
                                <Icon name=IconName::ShieldCheck />
                                <span>{move || tt(context, "Cluster.manageGrantsAction")}</span>
                            </button>
                        </Show>
                        <Show when=move || storage_manageable.get()>
                            <button
                                type="button"
                                class="af-btn"
                                aria-label=move || {
                                    let name = peer.with(|p| {
                                        p.as_ref().map(|p| p.name.clone()).unwrap_or_default()
                                    });
                                    tt_with(context, "Cluster.manageStorageAria", &[("peer", &name)])
                                }
                                on:click=move |_| {
                                    if let Some(current) = peer.get_untracked() {
                                        on_manage_storage.run(current);
                                    }
                                }
                            >
                                <Icon name=IconName::HardDrive />
                                <span>{move || tt(context, "Cluster.manageStorageAction")}</span>
                            </button>
                        </Show>
                        <Show when=move || editable.get()>
                            <button
                                type="button"
                                class="af-btn"
                                aria-label=move || {
                                    let name = peer.with(|p| {
                                        p.as_ref().map(|p| p.name.clone()).unwrap_or_default()
                                    });
                                    tt_with(context, "Cluster.editEndpointAria", &[("peer", &name)])
                                }
                                on:click=move |_| {
                                    if let Some(current) = peer.get_untracked() {
                                        on_edit.run(current);
                                    }
                                }
                            >
                                <Icon name=IconName::Pencil />
                                <span>{move || tt(context, "Cluster.editEndpointAction")}</span>
                            </button>
                        </Show>
                        <hr class="af-v2-divider af-v2-menu-sep" />
                        <button
                            type="button"
                            class="af-btn"
                            data-tone="danger"
                            aria-label=move || {
                                let name = peer.with(|p| {
                                    p.as_ref().map(|p| p.name.clone()).unwrap_or_default()
                                });
                                let key = match revoke_mode.get() {
                                    RevokeMode::ActiveOrDown => "Cluster.revokeLinkAria",
                                    RevokeMode::Pending => "Cluster.cancelPendingLinkAria",
                                    RevokeMode::AlreadyRevoked => "Cluster.removeRevokedLinkAria",
                                };
                                tt_with(context, key, &[("peer", &name)])
                            }
                            on:click=move |_| {
                                if let Some(current) = peer.get_untracked() {
                                    on_revoke.run(current);
                                }
                            }
                        >
                            <Icon name=IconName::Trash />
                            <span>
                                {move || {
                                    let key = match revoke_mode.get() {
                                        RevokeMode::ActiveOrDown => "Cluster.revokeLinkAction",
                                        RevokeMode::Pending => "Cluster.cancelPendingLinkAction",
                                        RevokeMode::AlreadyRevoked => "Cluster.removeRevokedLinkAction",
                                    };
                                    tt(context, key)
                                }}
                            </span>
                        </button>
                    </ActionMenu>
                    <button
                        type="button"
                        class="af-v2-icon-btn af-v2-icon-btn--sm af-cluster-peer-expand"
                        aria-expanded=move || details_open.get().to_string()
                        aria-controls=move || details_id.get_value()
                        aria-label=move || tt(context, "Cluster.grantsDetails")
                        title=move || tt(context, "Cluster.grantsDetails")
                        on:click=move |_| details_open.update(|open| *open = !*open)
                    >
                        <Icon name=IconName::ChevronDown />
                    </button>
                </div>
            </div>

            {move || {
                peer.with(|p| {
                    p.as_ref()
                        .and_then(|p| p.last_error.clone())
                        .filter(|msg| !msg.trim().is_empty())
                })
                .map(|err_msg| {
                    view! {
                        <div
                            role="status"
                            class="af-v2-callout af-cluster-peer-error"
                            data-tone="bad"
                        >
                            <Icon name=IconName::TriangleAlert />
                            <div class="min-w-0">
                                <p class="af-v2-callout-body break-words">
                                    <span class="af-v2-callout-title">
                                        {move || tt(context, "Cluster.lastErrorLabel")}
                                    </span>
                                    ": "
                                    {err_msg}
                                </p>
                            </div>
                        </div>
                    }
                })
            }}

            <Show when=move || details_open.get()>
                <div
                    id=move || details_id.get_value()
                    class="af-cluster-peer-details-body"
                >
                    <dl class="af-v2-facts" data-cols="4">
                        <div class="af-v2-fact af-v2-fact--wide">
                            <dt class="af-v2-fact-label">
                                {move || tt(context, "Cluster.colAccess")}
                            </dt>
                            <dd class="af-v2-fact-value af-cluster-access-detail">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    let (outbound, inbound) = peer.with(|p| {
                                        let Some(p) = p.as_ref() else {
                                            return (None, None);
                                        };
                                        let out = p
                                            .grants
                                            .outbound
                                            .as_ref()
                                            .and_then(|g| structured_access_detail(&locale, &g.access));
                                        let inc = p
                                            .grants
                                            .inbound
                                            .as_ref()
                                            .and_then(|g| structured_access_detail(&locale, &g.access));
                                        (out, inc)
                                    });
                                    if outbound.is_none() && inbound.is_none() {
                                        view! {
                                            <span>{tt(context, "Cluster.accessNoGrants")}</span>
                                        }
                                        .into_any()
                                    } else {
                                        view! {
                                            <div class="af-cluster-access-rows">
                                                {outbound.map(|detail| {
                                                    render_access_detail_row(
                                                        context,
                                                        "Cluster.accessDirectionOutbound",
                                                        detail,
                                                    )
                                                })}
                                                {inbound.map(|detail| {
                                                    render_access_detail_row(
                                                        context,
                                                        "Cluster.accessDirectionInbound",
                                                        detail,
                                                    )
                                                })}
                                            </div>
                                        }
                                        .into_any()
                                    }
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">
                                {move || tt(context, "Cluster.colVersion")}
                            </dt>
                            <dd class="af-v2-fact-value af-cluster-fact-wrap">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    peer.with(|p| {
                                        p.as_ref()
                                            .map(|p| {
                                                format_version(
                                                    &locale,
                                                    p.peer_version.as_deref(),
                                                    p.peer_protocol,
                                                )
                                            })
                                            .unwrap_or_default()
                                    })
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">
                                {move || tt(context, "Cluster.colCompatibility")}
                            </dt>
                            <dd class="af-v2-fact-value af-cluster-fact-col">
                                <span>{move || tt(context, compat_badge.get().0)}</span>
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    peer.with(|p| {
                                        p.as_ref().and_then(|p| compatibility_guidance(&locale, p))
                                    })
                                    .map(|hint| {
                                        view! {
                                            <span class="af-cluster-compat-hint">{hint}</span>
                                        }
                                    })
                                }}
                            </dd>
                        </div>
                    </dl>

                    <PeerRowStorageSummary peer=peer rtt_warn_ms=rtt_warn_ms />
                </div>
            </Show>
        </article>
    }
}

/// Whether the Edit endpoint form differs from the peer's current endpoint and port.
/// A blank port keeps the current one (the request omits it), so it is not a change.
pub fn endpoint_form_is_dirty(
    current_endpoint: &str,
    current_port: u16,
    endpoint_input: &str,
    port_input: &str,
) -> bool {
    let port = port_input.trim();
    endpoint_input.trim() != current_endpoint.trim()
        || (!port.is_empty() && port != current_port.to_string())
}

#[component]
pub fn EditEndpointModal(
    open: RwSignal<bool>,
    target: RwSignal<Option<PeerLinkView>>,
    on_refresh: Callback<()>,
) -> impl IntoView {
    let context = app();
    let endpoint_input = RwSignal::new(String::new());
    let port_input = RwSignal::new(String::new());
    let error = RwSignal::new(None::<PeerApiError>);
    let gate = DialogGate::new();
    let last_session =
        StoredValue::new((false, None::<String>, context.session_epoch.get_untracked()));

    Effect::new(move |_| {
        let is_open = open.get();
        let epoch = context.session_epoch.get();
        let target_id = if is_open {
            target.with(|peer| peer.as_ref().map(|p| p.id.clone()))
        } else {
            None
        };
        let next_session = (is_open, target_id, epoch);
        if last_session.get_value() == next_session {
            return;
        }
        last_session.set_value(next_session);
        gate.reset();
        error.set(None);
        if is_open {
            if let Some(peer) = target.get_untracked() {
                endpoint_input.set(peer.endpoint);
                port_input.set(peer.wg_port.to_string());
            } else {
                endpoint_input.set(String::new());
                port_input.set(String::new());
            }
        }
    });

    let dirty = Memo::new(move |_| {
        let endpoint = endpoint_input.get();
        let port = port_input.get();
        target.with(|peer| {
            peer.as_ref()
                .is_some_and(|p| endpoint_form_is_dirty(&p.endpoint, p.wg_port, &endpoint, &port))
        })
    });

    let submit = move || {
        if gate.is_busy_untracked() || !context.is_admin() || !dirty.get_untracked() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let req = match build_update_endpoint_request(
            &endpoint_input.get_untracked(),
            &port_input.get_untracked(),
        ) {
            Ok(req) => req,
            Err(key) => {
                error.set(Some(PeerApiError::client(tt(context, key))));
                return;
            }
        };
        let body = match serde_json::to_value(&req) {
            Ok(val) => val,
            Err(err) => {
                error.set(Some(PeerApiError::client(err.to_string())));
                return;
            }
        };
        let peer_id = peer.id.clone();
        let path = peer_endpoint_path(&peer.id);
        let peer_name = peer.name.clone();
        error.set(None);
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result =
                peer_api_request::<UpdateEndpointResponse>(&path, "PUT", Some(&body)).await;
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
            busy_guard.release();
            match result {
                Ok(_) => {
                    open.set(false);
                    on_refresh.run(());
                    context.toast_with(
                        "Cluster.endpointUpdatedToast",
                        &[("peer", &peer_name)],
                        false,
                    );
                }
                Err(api_err) => {
                    // Retain entered endpoint and port so the operator can correct and retry.
                    error.set(Some(api_err));
                }
            }
        });
    };

    let modal_title = Signal::derive(move || {
        let name = target.get().map(|peer| peer.name).unwrap_or_default();
        tt_with(context, "Cluster.editEndpointTitle", &[("peer", &name)])
    });

    view! {
        <Modal open=open title=modal_title>
            <form
                class="af-cluster-modal-form"
                on:submit=move |event| {
                    event.prevent_default();
                    submit();
                }
            >
                <p class="af-cluster-modal-meta break-all">
                    {move || {
                        target
                            .get()
                            .map(|peer| {
                                let current = endpoint_display(&peer.endpoint, peer.wg_port);
                                let template = tt(context, "Cluster.editEndpointCurrent");
                                if let Some((before, after)) = template.split_once("{endpoint}") {
                                    let before = before.to_string();
                                    let after = after.to_string();
                                    view! {
                                        <span>{before}</span>
                                        <span class="af-v2-mono">{current}</span>
                                        <span>{after}</span>
                                    }
                                    .into_any()
                                } else {
                                    view! {
                                        <span>
                                            {tt_with(
                                                context,
                                                "Cluster.editEndpointCurrent",
                                                &[("endpoint", &current)],
                                            )}
                                        </span>
                                    }
                                    .into_any()
                                }
                            })
                    }}
                </p>

                <div class="af-v2-callout af-cluster-modal-callout" data-tone="warn">
                    <Icon name=IconName::TriangleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || tt(context, "Cluster.effectsHeading")}
                        </p>
                        <ul class="af-cluster-effects-list">
                            <li>
                                {move || render_text_with_mono_tokens(
                                    &tt(context, "Cluster.editEndpointEffect1"),
                                    &["wg0", "afpeer0"],
                                )}
                            </li>
                            <li>{move || tt(context, "Cluster.editEndpointEffect2")}</li>
                            <li>{move || tt(context, "Cluster.editEndpointEffect3")}</li>
                        </ul>
                    </div>
                </div>

                <PeerErrorAlert error=error />

                <div class="af-v2-field">
                    <label for="cluster-edit-endpoint-host">
                        {move || tt(context, "Cluster.endpointHostLabel")}
                    </label>
                    <input
                        id="cluster-edit-endpoint-host"
                        type="text"
                        data-af-autofocus="true"
                        autocomplete="off"
                        required
                        class="af-v2-input"
                        placeholder=move || tt(context, "Cluster.endpointHostPlaceholder")
                        disabled=move || gate.is_busy()
                        prop:value=move || endpoint_input.get()
                        on:input=move |event| endpoint_input.set(event_target_value(&event))
                    />
                </div>

                <div class="af-v2-field">
                    <label for="cluster-edit-endpoint-port">
                        {move || tt(context, "Cluster.wgPortLabel")}
                    </label>
                    <input
                        id="cluster-edit-endpoint-port"
                        type="number"
                        min="1"
                        max="65535"
                        inputmode="numeric"
                        aria-describedby="cluster-edit-endpoint-port-hint"
                        class="af-v2-input"
                        disabled=move || gate.is_busy()
                        prop:value=move || port_input.get()
                        on:input=move |event| port_input.set(event_target_value(&event))
                    />
                    <p id="cluster-edit-endpoint-port-hint" class="af-cluster-field-hint">
                        {move || tt(context, "Cluster.wgPortHint")}
                    </p>
                </div>

                <div class="af-actions af-actions-end af-cluster-modal-actions">
                    // A clean dialog form says nothing: the disabled primary is enough.
                    // The live region stays mounted (off-screen) so edits are announced.
                    <span
                        role="status"
                        class="af-cluster-dirty-note"
                        class:sr-only=move || !dirty.get()
                    >
                        {move || dirty.get().then(|| tt(context, "Common.unsavedChanges"))}
                    </span>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        disabled=move || gate.is_busy()
                        on:click=move |_| open.set(false)
                    >
                        {move || tt(context, "Common.cancel")}
                    </button>
                    <button
                        type="submit"
                        class="af-v2-btn-primary af-v2-btn-primary--sm"
                        disabled=move || gate.is_busy() || !dirty.get()
                    >
                        {move || {
                            if gate.is_busy() {
                                tt(context, "Common.saving")
                            } else {
                                tt(context, "Cluster.saveEndpointAction")
                            }
                        }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
pub fn RevokeLinkModal(
    open: RwSignal<bool>,
    target: RwSignal<Option<PeerLinkView>>,
    on_refresh: Callback<()>,
) -> impl IntoView {
    let context = app();
    let error = RwSignal::new(None::<PeerApiError>);
    let gate = DialogGate::new();
    let last_session =
        StoredValue::new((false, None::<String>, context.session_epoch.get_untracked()));

    Effect::new(move |_| {
        let is_open = open.get();
        let epoch = context.session_epoch.get();
        let target_id = if is_open {
            target.with(|peer| peer.as_ref().map(|p| p.id.clone()))
        } else {
            None
        };
        let next_session = (is_open, target_id, epoch);
        if last_session.get_value() == next_session {
            return;
        }
        last_session.set_value(next_session);
        gate.reset();
        error.set(None);
    });

    let confirm_revoke = move || {
        if gate.is_busy_untracked() || !context.is_admin() {
            return;
        }
        let Some(peer) = target.get_untracked() else {
            return;
        };
        let mode = revoke_dialog_mode(&peer.state);
        let peer_id = peer.id.clone();
        let path = peer_revoke_path(&peer.id);
        let peer_name = peer.name.clone();
        error.set(None);
        let (token, mut busy_guard) = gate.begin(context.session_epoch);
        spawn_local(async move {
            let result = peer_api_request::<RevokePeerResponse>(&path, "DELETE", None).await;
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
            busy_guard.release();
            match result {
                Ok(resp) => {
                    open.set(false);
                    on_refresh.run(());
                    let toast_key = match mode {
                        RevokeMode::Pending => "Cluster.pendingLinkCancelledToast",
                        RevokeMode::AlreadyRevoked => "Cluster.revokedLinkRemovedToast",
                        RevokeMode::ActiveOrDown if resp.notice_delivered => {
                            "Cluster.linkRevokedNoticeToast"
                        }
                        RevokeMode::ActiveOrDown => "Cluster.linkRevokedLocalToast",
                    };
                    context.toast_with(toast_key, &[("peer", &peer_name)], false);
                }
                Err(api_err) => {
                    error.set(Some(api_err));
                }
            }
        });
    };

    let modal_title = Signal::derive(move || {
        let Some(peer) = target.get() else {
            return String::new();
        };
        let key = match revoke_dialog_mode(&peer.state) {
            RevokeMode::ActiveOrDown => "Cluster.revokeTitle",
            RevokeMode::Pending => "Cluster.cancelPendingTitle",
            RevokeMode::AlreadyRevoked => "Cluster.removeRevokedTitle",
        };
        tt_with(context, key, &[("peer", &peer.name)])
    });

    view! {
        <Modal open=open title=modal_title>
            <div class="af-cluster-modal-form">
                <div class="af-v2-callout af-cluster-modal-callout" data-tone="bad">
                    <Icon name=IconName::TriangleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || tt(context, "Cluster.revokeEffectsHeading")}
                        </p>
                        <ul class="af-cluster-effects-list">
                            {move || {
                                let Some(peer) = target.get() else {
                                    return Vec::new().collect_view();
                                };
                                let mode = revoke_dialog_mode(&peer.state);
                                revoke_consequence_keys(mode)
                                    .iter()
                                    .map(|key| {
                                        let peer_name = peer.name.clone();
                                        let key = *key;
                                        view! {
                                            <li>
                                                {move || render_text_with_mono_tokens(
                                                    &tt_with(context, key, &[("peer", &peer_name)]),
                                                    &["wg0", "afpeer0"],
                                                )}
                                            </li>
                                        }
                                    })
                                    .collect::<Vec<_>>()
                                    .collect_view()
                            }}
                        </ul>
                    </div>
                </div>

                <PeerErrorAlert error=error />

                <div class="af-actions af-actions-end af-cluster-modal-actions">
                    <button
                        type="button"
                        data-af-autofocus="true"
                        class="af-v2-btn af-v2-btn--sm"
                        // The same ghost dismiss as the shared `ConfirmDialog`.
                        data-variant="ghost"
                        disabled=move || gate.is_busy()
                        on:click=move |_| open.set(false)
                    >
                        {move || tt(context, "Common.cancel")}
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-tone="danger"
                        data-confirm="true"
                        disabled=move || gate.is_busy()
                        on:click=move |_| confirm_revoke()
                    >
                        {move || {
                            let Some(peer) = target.get() else {
                                return tt(context, "Cluster.confirmRevokeAction");
                            };
                            let key = match revoke_dialog_mode(&peer.state) {
                                RevokeMode::ActiveOrDown => "Cluster.confirmRevokeAction",
                                RevokeMode::Pending => "Cluster.confirmCancelPendingAction",
                                RevokeMode::AlreadyRevoked => "Cluster.confirmRemoveRevokedAction",
                            };
                            tt(context, key)
                        }}
                    </button>
                </div>
            </div>
        </Modal>
    }
}

#[component]
pub fn PeerDetailsDrawer(
    open: RwSignal<bool>,
    target: RwSignal<Option<PeerLinkView>>,
    now_secs: RwSignal<i64>,
) -> impl IntoView {
    let context = app();
    let drawer_title = Signal::derive(move || {
        let name = target.get().map(|peer| peer.name).unwrap_or_default();
        tt_with(context, "Cluster.peerDetailsTitle", &[("peer", &name)])
    });

    view! {
        <Drawer open=open title=drawer_title>
            {move || {
                target.get().map(|peer| {
                    let locale = crate::tabs::l10n::locale(context);
                    let pubkey_copy = peer.wg_pubkey.clone();
                    let storage_peer = peer.clone();
                    let endpoint = endpoint_display(&peer.endpoint, peer.wg_port);
                    let caps = if peer.capabilities.is_empty() {
                        translate(&locale, "Not reported")
                    } else {
                        peer.capabilities.join(", ")
                    };
                    let last_ok = peer
                        .last_ok_at
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .map(|seen| af_web_core::format::humanize_value(&seen, &locale))
                        .unwrap_or_else(|| translate(&locale, "Not reported"));
                    let pending_exp = peer.pending_expires_at;

                    view! {
                        <div class="af-cluster-drawer">
                            <div class="af-v2-panel">
                                <dl class="af-v2-facts" data-cols="2">
                                    <div class="af-v2-fact">
                                        <dt class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.colEndpoint")}
                                        </dt>
                                        <dd class="af-v2-fact-value af-v2-mono break-all">
                                            {endpoint}
                                        </dd>
                                    </div>
                                    <div class="af-v2-fact">
                                        <dt class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.colTunnelIp")}
                                        </dt>
                                        <dd class="af-v2-fact-value af-v2-mono break-all">
                                            {peer.tunnel_ip.clone()}
                                        </dd>
                                    </div>
                                </dl>
                                <dl class="af-v2-facts" data-cols="2">
                                    <div class="af-v2-fact">
                                        <dt class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.detailLastHealthy")}
                                        </dt>
                                        <dd class="af-v2-fact-value tabular-nums">{last_ok}</dd>
                                    </div>
                                    <div class="af-v2-fact">
                                        <dt class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.detailFailures")}
                                        </dt>
                                        <dd class="af-v2-fact-value af-v2-mono tabular-nums">
                                            {peer.consecutive_failures}
                                        </dd>
                                    </div>
                                </dl>
                                <dl class="af-v2-facts" data-cols="2">
                                    <div class="af-v2-fact">
                                        <dt class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.detailCreatedAt")}
                                        </dt>
                                        <dd class="af-v2-fact-value tabular-nums" title=peer.created_at.clone()>
                                            {crate::tabs::l10n::fmt_time(context, &peer.created_at)}
                                        </dd>
                                    </div>
                                    <div class="af-v2-fact">
                                        <dt class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.detailUpdatedAt")}
                                        </dt>
                                        <dd class="af-v2-fact-value tabular-nums" title=peer.updated_at.clone()>
                                            {crate::tabs::l10n::fmt_time(context, &peer.updated_at)}
                                        </dd>
                                    </div>
                                </dl>
                                {pending_exp.map(|exp| {
                                    view! {
                                        <dl class="af-v2-facts" data-cols="2">
                                            <div class="af-v2-fact af-v2-fact--wide">
                                                <dt class="af-v2-fact-label">
                                                    {move || tt(context, "Cluster.detailPendingExpiry")}
                                                </dt>
                                                <dd
                                                    aria-live="off"
                                                    class="af-v2-fact-value af-v2-mono af-cluster-warn-text"
                                                >
                                                    {move || {
                                                        let loc = crate::tabs::l10n::locale(context);
                                                        format_countdown(&loc, exp, now_secs.get()).0
                                                    }}
                                                </dd>
                                            </div>
                                        </dl>
                                    }
                                })}
                            </div>

                            <div class="af-v2-panel af-cluster-drawer-block">
                                <p class="af-v2-fact-label">
                                    {move || tt(context, "Cluster.detailWgPubkey")}
                                </p>
                                <div class="af-cluster-keyfield af-v2-keyfield">
                                    <code class="af-v2-mono af-cluster-pubkey-code af-v2-pubkey-code">
                                        {peer.wg_pubkey.clone()}
                                    </code>
                                    <button
                                        type="button"
                                        class="af-v2-icon-btn af-v2-icon-btn--sm"
                                        aria-label=move || tt(context, "Cluster.copyPubkey")
                                        title=move || tt(context, "Cluster.copyPubkey")
                                        on:click=move |_| {
                                            copy_text_to_clipboard(context, pubkey_copy.clone());
                                        }
                                    >
                                        <Icon name=IconName::Copy />
                                    </button>
                                </div>
                            </div>

                            <div class="af-v2-panel af-cluster-drawer-block">
                                <dl class="af-cluster-drawer-list">
                                    <div>
                                        <dt class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.detailCapabilities")}
                                        </dt>
                                        <dd class="af-v2-mono af-cluster-fact-wrap">{caps}</dd>
                                    </div>
                                    <PeerDrawerStorage peer=storage_peer />
                                </dl>
                            </div>
                        </div>
                    }
                })
            }}
        </Drawer>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_empty_unlinked_peers_snapshot_fixture() {
        let payload = json!({
            "identity": null,
            "peer_protocol": 1,
            "capabilities": ["links"],
            "rtt_warn_ms": 25.0,
            "peers": [],
            "pairing_windows": [],
            "pairing_attempts": [],
            "detected_endpoints": [
                {
                    "interface": "eth0",
                    "address": "10.0.0.10",
                    "family": "ipv4",
                    "recommended": true
                }
            ]
        });

        let snapshot: PeersSnapshot = serde_json::from_value(payload).unwrap();
        assert!(is_unlinked_empty_state(&snapshot));
        assert_eq!(snapshot.peer_protocol, 1);
        assert_eq!(snapshot.capabilities, vec!["links"]);
        assert_eq!(snapshot.detected_endpoints.len(), 1);
        assert!(snapshot.detected_endpoints[0].recommended);
    }

    #[test]
    fn parses_full_p3_peers_snapshot_and_public_projections() {
        let payload = json!({
            "identity": {
                "wg_pubkey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                "tunnel_ip": "10.231.0.1",
                "wg_port": 51821,
                "listen_port": 9443,
                "created_at": "2026-11-23T10:00:00Z"
            },
            "peer_protocol": 1,
            "capabilities": ["links"],
            "rtt_warn_ms": 25.0,
            "peers": [
                {
                    "id": "link-1",
                    "name": "media-2",
                    "wg_pubkey": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=",
                    "tunnel_ip": "10.231.0.2",
                    "endpoint": "10.0.0.20",
                    "wg_port": 51821,
                    "state": "active",
                    "peer_version": "4.0.0",
                    "peer_protocol": 1,
                    "capabilities": ["links"],
                    "compatibility": "compatible",
                    "missing_capabilities": [],
                    "rtt_ms": 1.45,
                    "high_latency": false,
                    "last_ok_at": "2026-11-23T10:05:00Z",
                    "last_error": null,
                    "consecutive_failures": 0,
                    "pending_attempt_id": null,
                    "pending_expires_at": null,
                    "created_at": "2026-11-23T10:00:00Z",
                    "updated_at": "2026-11-23T10:05:00Z",
                    "grants": { "inbound": null, "outbound": null },
                    "exports": [],
                    "mounts": [],
                    "transcode_worker": null
                },
                {
                    "id": "link-2",
                    "name": "archive-3",
                    "wg_pubkey": "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=",
                    "tunnel_ip": "10.231.0.3",
                    "endpoint": "fd00::30",
                    "wg_port": 51821,
                    "state": "revoked",
                    "peer_version": "3.9.0",
                    "peer_protocol": 0,
                    "capabilities": [],
                    "compatibility": "incompatible",
                    "missing_capabilities": ["links"],
                    "rtt_ms": null,
                    "high_latency": false,
                    "last_ok_at": null,
                    "last_error": "Link revoked by archive-3",
                    "consecutive_failures": 2,
                    "pending_attempt_id": null,
                    "pending_expires_at": null,
                    "created_at": "2026-11-23T10:00:00Z",
                    "updated_at": "2026-11-23T10:06:00Z",
                    "grants": { "inbound": null, "outbound": null },
                    "exports": [],
                    "mounts": [],
                    "transcode_worker": null
                }
            ],
            "pairing_windows": [],
            "pairing_attempts": [],
            "detected_endpoints": []
        });

        let snapshot: PeersSnapshot = serde_json::from_value(payload).unwrap();
        assert!(!is_unlinked_empty_state(&snapshot));
        assert_eq!(snapshot.peers.len(), 2);

        let p1 = &snapshot.peers[0];
        assert_eq!(
            status_presentation(&p1.state),
            ("Cluster.statusHealthy", "success")
        );
        assert_eq!(
            compatibility_presentation(&p1.compatibility),
            ("Cluster.compatCompatible", "success")
        );
        assert_eq!(format_rtt("en", p1.rtt_ms), "1.4 ms");
        assert_eq!(
            format_version("en", p1.peer_version.as_deref(), p1.peer_protocol),
            "4.0.0 · protocol v1"
        );
        assert_eq!(
            endpoint_display(&p1.endpoint, p1.wg_port),
            "10.0.0.20:51821"
        );
        assert!(can_edit_endpoint(&p1.state));
        assert_eq!(revoke_dialog_mode(&p1.state), RevokeMode::ActiveOrDown);
        assert!(compatibility_guidance("en", p1).is_none());

        let p2 = &snapshot.peers[1];
        assert_eq!(
            status_presentation(&p2.state),
            ("Cluster.statusRevoked", "danger")
        );
        assert_eq!(
            compatibility_presentation(&p2.compatibility),
            ("Cluster.compatIncompatible", "danger")
        );
        assert_eq!(format_rtt("en", p2.rtt_ms), "Not reported");
        assert_eq!(
            endpoint_display(&p2.endpoint, p2.wg_port),
            "[fd00::30]:51821"
        );
        assert!(!can_edit_endpoint(&p2.state));
        assert_eq!(revoke_dialog_mode(&p2.state), RevokeMode::AlreadyRevoked);
        assert_eq!(
            compatibility_guidance("en", p2).as_deref(),
            Some("Update archive-3 to a compatible peer protocol version.")
        );
        assert_eq!(p2.last_error.as_deref(), Some("Link revoked by archive-3"));
    }

    #[test]
    fn direction_and_access_summaries_reflect_bidirectional_link_and_separate_grants() {
        let mut peer = PeerLinkView {
            name: "media-2".to_string(),
            state: "active".to_string(),
            ..Default::default()
        };

        assert_eq!(direction_summary("en", &peer), "No management grants");
        assert_eq!(access_summary("en", &peer), "No management grants");

        // Inbound grant only (media-2 can view services on this server).
        peer.grants.inbound = Some(GrantSummaryView {
            id: "g-in".to_string(),
            access: AccessMapView {
                services: AccessLevel::Read,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(direction_summary("en", &peer), "Inbound management only");
        assert_eq!(
            access_summary("en", &peer),
            "Inbound (media-2): Read-only: services"
        );

        // Two-way grants (this server has full read-write on media-2; media-2 has read-only services here).
        peer.grants.outbound = Some(GrantSummaryView {
            id: "g-out".to_string(),
            access: AccessMapView {
                services: AccessLevel::Write,
                marketplace: AccessLevel::Write,
                settings: AccessLevel::Write,
                files: AccessLevel::Write,
                users: AccessLevel::Write,
                network: AccessLevel::Write,
                updates: AccessLevel::Write,
                transcoding: AccessLevel::Write,
            },
            ..Default::default()
        });
        assert_eq!(direction_summary("en", &peer), "Two-way management");
        assert_eq!(
            access_summary("en", &peer),
            "Outbound (to media-2): Read and write (everything) · Inbound (media-2): Read-only: services"
        );

        // Outbound read-only all only.
        peer.grants.inbound = None;
        peer.grants.outbound = Some(GrantSummaryView {
            id: "g-out-ro".to_string(),
            access: AccessMapView {
                services: AccessLevel::Read,
                marketplace: AccessLevel::Read,
                settings: AccessLevel::Read,
                files: AccessLevel::Read,
                users: AccessLevel::Read,
                network: AccessLevel::Read,
                updates: AccessLevel::Read,
                transcoding: AccessLevel::Read,
            },
            ..Default::default()
        });
        assert_eq!(direction_summary("en", &peer), "Outbound management only");
    }

    #[test]
    fn update_endpoint_request_and_revoke_response_match_backend_contracts() {
        let req = build_update_endpoint_request(" 10.0.0.25 ", "").unwrap();
        let encoded = serde_json::to_value(&req).unwrap();
        assert_eq!(encoded, json!({"endpoint": "10.0.0.25"}));

        let req_with_port = build_update_endpoint_request("peer.example.com", "51822").unwrap();
        let encoded_with_port = serde_json::to_value(&req_with_port).unwrap();
        assert_eq!(
            encoded_with_port,
            json!({"endpoint": "peer.example.com", "wg_port": 51822})
        );

        assert_eq!(
            build_update_endpoint_request("  ", "51821").unwrap_err(),
            "Cluster.validationEndpointRequired"
        );
        assert_eq!(
            build_update_endpoint_request("10.0.0.25", "0").unwrap_err(),
            "Cluster.validationPortInvalid"
        );
        assert_eq!(
            build_update_endpoint_request("10.0.0.25", "70000").unwrap_err(),
            "Cluster.validationPortInvalid"
        );

        let revoke_resp: RevokePeerResponse = serde_json::from_value(json!({
            "revoked": true,
            "link_id": "link-1",
            "name": "media-2",
            "notice_delivered": true
        }))
        .unwrap();
        assert!(revoke_resp.revoked);
        assert!(revoke_resp.notice_delivered);

        assert_eq!(revoke_consequence_keys(RevokeMode::ActiveOrDown).len(), 4);
        assert_eq!(revoke_consequence_keys(RevokeMode::Pending).len(), 2);
        assert_eq!(revoke_consequence_keys(RevokeMode::AlreadyRevoked).len(), 2);
    }

    #[test]
    fn keyed_peer_ids_stay_stable_while_row_projection_updates_live_across_health_polls() {
        let owner = Owner::new();
        owner.with(|| {
            let peers = RwSignal::new(vec![PeerLinkView {
                id: "link-1".into(),
                name: "media-2".into(),
                endpoint: "192.0.2.21".into(),
                wg_port: 51821,
                state: "active".into(),
                rtt_ms: Some(8.0),
                high_latency: false,
                compatibility: "compatible".into(),
                ..Default::default()
            }]);
            let peer_ids = Memo::new(move |_| {
                peers.with(|list| list.iter().map(|peer| peer.id.clone()).collect::<Vec<_>>())
            });
            let row = Memo::new(move |_| {
                peers.with(|list| list.iter().find(|peer| peer.id == "link-1").cloned())
            });

            assert_eq!(peer_ids.get(), vec!["link-1".to_string()]);
            assert_eq!(
                row.get().as_ref().map(|p| p.endpoint.as_str()),
                Some("192.0.2.21")
            );
            assert_eq!(row.get().and_then(|p| p.rtt_ms), Some(8.0));

            // Simulate a 10s health poll updating RTT, endpoint, status, and last_error.
            peers.set(vec![PeerLinkView {
                id: "link-1".into(),
                name: "media-2".into(),
                endpoint: "192.0.2.44".into(),
                wg_port: 51822,
                state: "down".into(),
                rtt_ms: Some(145.5),
                high_latency: true,
                last_error: Some("WireGuard handshake stale".into()),
                compatibility: "compatible".into(),
                ..Default::default()
            }]);

            assert_eq!(peer_ids.get(), vec!["link-1".to_string()]);
            let updated = row.get().expect("keyed peer row remains present");
            assert_eq!(updated.endpoint, "192.0.2.44");
            assert_eq!(updated.wg_port, 51822);
            assert_eq!(updated.state, "down");
            assert_eq!(updated.rtt_ms, Some(145.5));
            assert!(updated.high_latency);
            assert_eq!(
                updated.last_error.as_deref(),
                Some("WireGuard handshake stale")
            );
            assert!(can_edit_endpoint(&updated.state));
        });
    }

    #[test]
    fn grant_controls_are_limited_to_usable_completed_links() {
        let active_compatible = PeerLinkView {
            state: "active".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(can_manage_grants(&active_compatible));

        let active_limited = PeerLinkView {
            state: "active".into(),
            compatibility: "limited".into(),
            ..Default::default()
        };
        assert!(can_manage_grants(&active_limited));

        let mut link_only = active_limited.clone();
        link_only.missing_capabilities.push("grants".into());
        assert!(!can_manage_grants(&link_only));
        link_only.grants.inbound = Some(GrantSummaryView::default());
        assert!(can_manage_grants(&link_only));
        assert!(!supports_grant_delivery(&link_only));

        let active_incompatible = PeerLinkView {
            state: "active".into(),
            compatibility: "incompatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_grants(&active_incompatible));

        let pending = PeerLinkView {
            state: "pending".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_grants(&pending));

        let revoked = PeerLinkView {
            state: "revoked".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_grants(&revoked));

        let down_no_grants = PeerLinkView {
            state: "down".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_grants(&down_no_grants));

        let down_with_inbound = PeerLinkView {
            state: "down".into(),
            compatibility: "compatible".into(),
            grants: LinkGrantsView {
                inbound: Some(GrantSummaryView {
                    id: "g-in".into(),
                    access: AccessMapView {
                        services: AccessLevel::Read,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                outbound: None,
            },
            ..Default::default()
        };
        assert!(can_manage_grants(&down_with_inbound));
    }

    #[test]
    fn storage_controls_gate_by_link_state_capability_and_existing_rows() {
        let active_compatible = PeerLinkView {
            state: "active".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(can_manage_storage(&active_compatible));
        assert!(supports_storage_catalog(&active_compatible));

        let mut active_missing_storage = PeerLinkView {
            state: "active".into(),
            compatibility: "limited".into(),
            missing_capabilities: vec!["storage".into()],
            ..Default::default()
        };
        assert!(!supports_storage_catalog(&active_missing_storage));
        assert!(!can_manage_storage(&active_missing_storage));
        active_missing_storage.exports.push(PeerExportView {
            id: "exp-1".into(),
            path: "/srv/media/movies".into(),
            ..Default::default()
        });
        assert!(can_manage_storage(&active_missing_storage));

        let mut incompatible = PeerLinkView {
            state: "active".into(),
            compatibility: "incompatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_storage(&incompatible));
        incompatible.mounts.push(PeerMountView {
            id: "mnt-1".into(),
            remote_path: "/srv/media/movies".into(),
            mount_path: "/mnt/af-peers/media-2/movies".into(),
            ..Default::default()
        });
        assert!(can_manage_storage(&incompatible));

        let pending = PeerLinkView {
            state: "pending".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_storage(&pending));

        let revoked = PeerLinkView {
            state: "revoked".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_storage(&revoked));

        let mut down = PeerLinkView {
            state: "down".into(),
            compatibility: "compatible".into(),
            ..Default::default()
        };
        assert!(!can_manage_storage(&down));
        down.mounts.push(PeerMountView {
            id: "mnt-down".into(),
            remote_path: "/srv/media/movies".into(),
            mount_path: "/mnt/af-peers/media-2/movies".into(),
            state: "stopped_link_down".into(),
            ..Default::default()
        });
        assert!(can_manage_storage(&down));
    }

    #[test]
    fn supports_transcode_respects_compatibility_and_capability_lists() {
        let compatible = PeerLinkView {
            compatibility: "compatible".into(),
            capabilities: vec![
                "links".into(),
                "grants".into(),
                "storage".into(),
                "transcode".into(),
            ],
            ..Default::default()
        };
        assert!(supports_transcode(&compatible));

        let missing_cap = PeerLinkView {
            compatibility: "limited".into(),
            capabilities: vec!["links".into(), "grants".into(), "storage".into()],
            missing_capabilities: vec!["transcode".into()],
            ..Default::default()
        };
        assert!(!supports_transcode(&missing_cap));

        let explicit_without_transcode = PeerLinkView {
            compatibility: "limited".into(),
            capabilities: vec!["links".into(), "grants".into()],
            ..Default::default()
        };
        assert!(!supports_transcode(&explicit_without_transcode));

        let incompatible = PeerLinkView {
            compatibility: "incompatible".into(),
            capabilities: vec!["transcode".into()],
            ..Default::default()
        };
        assert!(!supports_transcode(&incompatible));
    }

    #[test]
    fn edit_endpoint_form_is_dirty_only_when_a_field_differs() {
        let dirty = |host, port| endpoint_form_is_dirty("192.0.2.21", 51821, host, port);
        assert!(!dirty("192.0.2.21", "51821"));
        assert!(!dirty(" 192.0.2.21 ", "51821 "));
        assert!(!dirty("192.0.2.21", ""));
        assert!(dirty("192.0.2.22", "51821"));
        assert!(dirty("192.0.2.22", ""));
        assert!(dirty("192.0.2.21", "51999"));
        assert!(dirty("", "51821"));
    }

    #[test]
    fn peer_card_status_warns_only_for_a_slow_healthy_link() {
        assert_eq!(
            peer_card_status("active", true),
            ("Cluster.statusHighLatency", "warning")
        );
        assert_eq!(
            peer_card_status("active", false),
            status_presentation("active")
        );
        for state in ["pending", "down", "revoked"] {
            assert_eq!(peer_card_status(state, true), status_presentation(state));
        }
    }

    #[test]
    fn compact_peer_card_helpers_classify_tones_direction_and_access() {
        assert_eq!(v2_tone("success"), "ok");
        assert_eq!(v2_tone("ok"), "ok");
        assert_eq!(v2_tone("warning"), "warn");
        assert_eq!(v2_tone("warn"), "warn");
        assert_eq!(v2_tone("danger"), "bad");
        assert_eq!(v2_tone("bad"), "bad");
        assert_eq!(v2_tone("accent"), "accent");
        assert_eq!(v2_tone("muted"), "idle");

        let mut peer = PeerLinkView {
            name: "nova.example.com".into(),
            state: "active".into(),
            ..Default::default()
        };

        assert_eq!(compact_direction_summary("en", &peer), "No grants");
        assert_eq!(compact_access_summary("en", &peer), "No grants");

        peer.grants.outbound = Some(GrantSummaryView {
            id: "g-out".into(),
            access: AccessMapView {
                transcoding: AccessLevel::Write,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(compact_direction_summary("en", &peer), "Outbound only");
        assert_eq!(compact_access_summary("en", &peer), "Transcoding write");

        peer.grants.inbound = Some(GrantSummaryView {
            id: "g-in".into(),
            access: AccessMapView {
                services: AccessLevel::Read,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(compact_direction_summary("en", &peer), "Two-way");
        assert_eq!(
            compact_access_summary("en", &peer),
            "Out: Transcoding write · In: Services read"
        );

        peer.grants.outbound = Some(GrantSummaryView {
            id: "g-out-mix".into(),
            access: AccessMapView {
                services: AccessLevel::Write,
                marketplace: AccessLevel::Write,
                settings: AccessLevel::Write,
                files: AccessLevel::Write,
                updates: AccessLevel::Write,
                transcoding: AccessLevel::Write,
                users: AccessLevel::None,
                network: AccessLevel::None,
            },
            ..Default::default()
        });
        peer.grants.inbound = Some(GrantSummaryView {
            id: "g-in-2".into(),
            access: AccessMapView {
                services: AccessLevel::Read,
                network: AccessLevel::Read,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(
            compact_access_summary("en", &peer),
            "Out: 6 areas write · In: 2 areas read"
        );

        peer.grants.outbound = None;
        assert_eq!(compact_direction_summary("en", &peer), "Inbound only");
        assert_eq!(compact_access_summary("en", &peer), "2 areas read");
    }

    #[test]
    fn structured_access_detail_separates_write_and_read_areas_cleanly() {
        let empty = AccessMapView::default();
        assert_eq!(structured_access_detail("en", &empty), None);

        let all_write = AccessMapView {
            services: AccessLevel::Write,
            marketplace: AccessLevel::Write,
            settings: AccessLevel::Write,
            files: AccessLevel::Write,
            users: AccessLevel::Write,
            network: AccessLevel::Write,
            updates: AccessLevel::Write,
            transcoding: AccessLevel::Write,
        };
        assert_eq!(
            structured_access_detail("en", &all_write),
            Some(StructuredAccessDetail::ReadWriteAll)
        );

        let all_read = AccessMapView {
            services: AccessLevel::Read,
            marketplace: AccessLevel::Read,
            settings: AccessLevel::Read,
            files: AccessLevel::Read,
            users: AccessLevel::Read,
            network: AccessLevel::Read,
            updates: AccessLevel::Read,
            transcoding: AccessLevel::Read,
        };
        assert_eq!(
            structured_access_detail("en", &all_read),
            Some(StructuredAccessDetail::ReadOnlyAll)
        );

        let mixed = AccessMapView {
            services: AccessLevel::Write,
            updates: AccessLevel::Write,
            users: AccessLevel::Read,
            network: AccessLevel::Read,
            ..Default::default()
        };
        assert_eq!(
            structured_access_detail("en", &mixed),
            Some(StructuredAccessDetail::Buckets {
                write_areas: vec!["services".into(), "updates".into()],
                read_areas: vec!["users".into(), "network".into()],
            })
        );
    }
}
