//! JSON bodies of the Cluster page: `/api/v1/admin/peers*`.
//!
//! `af-api` serializes these types and the WASM frontend deserializes them, so a renamed field
//! breaks the build on both sides. They describe the *admin API of one server*. Messages that
//! AetherFlow servers send each other over the tunnel follow the versioned peer protocol and are
//! defined next to that protocol in `af-api`, not here.
//!
//! Responses default missing keys and ignore unknown ones, because the dashboard and the API are
//! delivered separately. Requests reject unknown keys.

use crate::secret_zeroize::SecretString;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

const REDACTED: &str = "[REDACTED]";

/// Writes a secret to the wire. The wrapper refuses to serialize itself, so each field opts in.
fn expose_secret<S: Serializer>(secret: &SecretString, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.expose_secret())
}

// ─────────────────────────────────────────────────────────────────────────────
// Grant access map
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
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

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

/// Access level per dashboard area.
///
/// Decoding is strict (unknown areas and levels are errors) because the same type authorizes
/// grants, is stored in the database and travels in the peer protocol. API responses such as
/// [`GrantSummaryView`] decode it tolerantly instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AccessMap {
    #[serde(default)]
    pub services: AccessLevel,
    #[serde(default)]
    pub marketplace: AccessLevel,
    #[serde(default)]
    pub settings: AccessLevel,
    #[serde(default)]
    pub files: AccessLevel,
    #[serde(default)]
    pub users: AccessLevel,
    #[serde(default)]
    pub network: AccessLevel,
    #[serde(default)]
    pub updates: AccessLevel,
    #[serde(default)]
    pub transcoding: AccessLevel,
}

impl AccessMap {
    const fn uniform(level: AccessLevel) -> Self {
        Self {
            services: level,
            marketplace: level,
            settings: level,
            files: level,
            users: level,
            network: level,
            updates: level,
            transcoding: level,
        }
    }

    pub const fn none() -> Self {
        Self::uniform(AccessLevel::None)
    }

    pub const fn read_only_all() -> Self {
        Self::uniform(AccessLevel::Read)
    }

    pub const fn read_write_all() -> Self {
        Self::uniform(AccessLevel::Write)
    }

    pub fn get(&self, area: &str) -> AccessLevel {
        match area {
            "services" => self.services,
            "marketplace" => self.marketplace,
            "settings" => self.settings,
            "files" => self.files,
            "users" => self.users,
            "network" => self.network,
            "updates" => self.updates,
            "transcoding" => self.transcoding,
            _ => AccessLevel::None,
        }
    }

    pub fn set(&mut self, area: &str, level: AccessLevel) -> bool {
        match area {
            "services" => self.services = level,
            "marketplace" => self.marketplace = level,
            "settings" => self.settings = level,
            "files" => self.files = level,
            "users" => self.users = level,
            "network" => self.network = level,
            "updates" => self.updates = level,
            "transcoding" => self.transcoding = level,
            _ => return false,
        }
        true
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

    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    pub fn from_json(raw: &str) -> serde_json::Result<Self> {
        serde_json::from_str(raw)
    }
}

/// Decodes an [`AccessMap`] from an API response, skipping areas and levels this build does not
/// know. An unrecognized level reads as no access, so the dashboard never offers an action it
/// cannot confirm.
fn tolerant_access_map<'de, D: Deserializer<'de>>(deserializer: D) -> Result<AccessMap, D::Error> {
    let raw = Option::<BTreeMap<String, Value>>::deserialize(deserializer)?.unwrap_or_default();
    let mut access = AccessMap::none();
    for (area, level) in raw {
        if let Ok(level) = AccessLevel::deserialize(level) {
            access.set(&area, level);
        }
    }
    Ok(access)
}

// ─────────────────────────────────────────────────────────────────────────────
// GET /admin/peers
// ─────────────────────────────────────────────────────────────────────────────

/// Error body returned by every peer admin route, and embedded where one part of a response failed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerErrorEnvelope {
    pub code: String,
    pub server: String,
    pub step: String,
    pub message: String,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrantSummaryView {
    pub id: String,
    pub run_as_user_id: i64,
    #[serde(deserialize_with = "tolerant_access_map")]
    pub access: AccessMap,
    pub created_by: String,
    pub created_at: String,
}

/// Body of `GET`, `PUT` and `DELETE /admin/peers/:id/grant`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkGrantsView {
    pub inbound: Option<GrantSummaryView>,
    pub outbound: Option<GrantSummaryView>,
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

/// Saved transcode worker settings and last probe result for one link.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerTranscodeWorkerView {
    pub link_id: String,
    pub enabled: bool,
    pub weight: i64,
    pub max_jobs: i64,
    pub ffmpeg_version: Option<String>,
    /// JSON array text exactly as stored, not a decoded list.
    pub encoders: Option<String>,
    pub render_node: Option<String>,
    pub parity_ok: bool,
    pub parity_error: Option<String>,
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
    /// `compatible`, `limited`, `incompatible` or `unknown`; newer servers may add values.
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
    pub transcode_worker: Option<PeerTranscodeWorkerView>,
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

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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

impl fmt::Debug for PairingAttemptView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingAttemptView")
            .field("id", &self.id)
            .field("window_id", &self.window_id)
            .field("remote_name", &self.remote_name)
            .field("status", &self.status)
            .field(
                "comparison_code",
                &self.comparison_code.as_ref().map(|_| REDACTED),
            )
            .field("expires_at", &self.expires_at)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// Local network address offered as the WireGuard endpoint when pairing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetectedEndpointView {
    pub interface: String,
    pub address: String,
    pub family: String,
    pub recommended: bool,
}

/// Body of `GET /admin/peers`.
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

// ─────────────────────────────────────────────────────────────────────────────
// Links and grants
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateEndpointRequest {
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_port: Option<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateEndpointResponse {
    pub peer: PeerLinkView,
    pub updated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RevokePeerResponse {
    pub revoked: bool,
    pub link_id: String,
    pub name: String,
    pub notice_delivered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveGrantRequest {
    pub access: AccessMap,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendGrantOfferResponse {
    pub sent: bool,
}

// ─────────────────────────────────────────────────────────────────────────────
// Pairing
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenPairingWindowRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_port: Option<u16>,
}

/// The window id and pairing string are required: a window that opened without them must show an
/// error, not an empty code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPairingWindowResponse {
    pub window_id: String,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub ttl_seconds: i64,
    /// Carries the one-time pairing code.
    #[serde(serialize_with = "expose_secret")]
    pub pairing_string: SecretString,
    #[serde(default)]
    pub https_url: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub wg_port: u16,
    #[serde(default)]
    pub tunnel_ip: String,
    #[serde(default)]
    pub wg_pubkey: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClosePairingWindowResponse {
    pub closed: bool,
    pub window_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloseAllPairingWindowsResponse {
    pub closed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartPairingRequest {
    /// Carries the other server's one-time pairing code.
    #[serde(serialize_with = "expose_secret")]
    pub pairing_string: SecretString,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_name: Option<String>,
}

/// The ids and the comparison code are required: the operator has to compare the code before
/// confirming, so a missing one must show an error.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartPairingResponse {
    pub link_id: String,
    pub attempt_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub remote_server_name: String,
    pub comparison_code: String,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub state: String,
}

impl fmt::Debug for StartPairingResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartPairingResponse")
            .field("link_id", &self.link_id)
            .field("attempt_id", &self.attempt_id)
            .field("name", &self.name)
            .field("remote_server_name", &self.remote_server_name)
            .field("comparison_code", &REDACTED)
            .field("expires_at", &self.expires_at)
            .field("state", &self.state)
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmPairingRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfirmPairingResponse {
    pub link_id: String,
    pub name: String,
    pub state: String,
    pub attempt_id: String,
    pub confirmed: bool,
    /// Present only when this call activated the link; repeating a finished confirmation omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CancelPairingResponse {
    pub cancelled: bool,
    pub attempt_id: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Storage
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerExportListResponse {
    pub exports: Vec<PeerExportView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePeerExportRequest {
    pub path: String,
    #[serde(default)]
    pub writable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CreatePeerExportResponse {
    pub export: PeerExportView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeletePeerExportRequest {
    pub export_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerMountListResponse {
    pub mounts: Vec<PeerMountView>,
    pub available_exports: Vec<PeerExportView>,
    /// Why the peer's exports could not be listed; the mounts are still valid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exports_error: Option<PeerErrorEnvelope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePeerMountRequest {
    pub export_id: String,
    #[serde(default)]
    pub writable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CreatePeerMountResponse {
    pub mount: PeerMountView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeletePeerMountRequest {
    pub mount_id: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Distributed transcoding: GET / PUT /admin/peers/transcode
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeRenderNodeView {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vaapi_driver: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vaapi_decode_codecs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vaapi_encode_codecs: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub supports_vpp: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalTranscodeInfoView {
    pub server_name: String,
    pub ffmpeg_version: Option<String>,
    pub package_name: Option<String>,
    pub package_version: Option<String>,
    pub encoders: Vec<String>,
    pub hw_decoders: Vec<String>,
    pub hw_encoders_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapt_backend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_usage_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_usage_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vulkan_compute: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vulkan_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vulkan_video: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vulkan_video_decode_codecs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vulkan_video_encode_codecs: Vec<String>,
    pub render_nodes: Vec<TranscodeRenderNodeView>,
    pub primary_render_node: Option<String>,
    pub transcoding_temp_path: String,
    pub tmp_dir: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeWorkerView {
    pub link_id: String,
    pub peer_name: String,
    pub link_state: String,
    pub compatibility: String,
    pub supports_transcode: bool,
    pub has_transcode_write_grant: bool,
    pub has_updates_write_grant: bool,
    pub enabled: bool,
    pub eligible: bool,
    pub ineligible_reason: Option<String>,
    pub weight: i64,
    pub max_jobs: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_max_jobs: Option<usize>,
    pub effective_max_jobs: usize,
    pub active_jobs: usize,
    pub unhealthy_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_socket_ready: Option<bool>,
    pub ffmpeg_version: Option<String>,
    pub package_version: Option<String>,
    pub ffmpeg_mismatch: bool,
    pub ffmpeg_mismatch_message: Option<String>,
    /// Which side has to update to resolve the mismatch: `local` or `peer`.
    pub align_target: Option<String>,
    pub encoders: Vec<String>,
    pub hw_decoders: Vec<String>,
    pub hw_encoders_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapt_backend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_usage_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_usage_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vulkan_compute: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vulkan_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vulkan_video: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vulkan_video_decode_codecs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vulkan_video_encode_codecs: Vec<String>,
    pub render_node: Option<String>,
    pub parity_ok: bool,
    pub parity_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeJobView {
    pub id: String,
    pub link_id: Option<String>,
    pub peer_name: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub exit_code: Option<i32>,
    pub request_id: Option<String>,
    pub ran_locally: bool,
    pub source_app: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeAppView {
    /// A [`TranscodeAppId`](crate::transcode_apps::TranscodeAppId) name. Text, so that a dashboard
    /// still lists an app it does not know yet.
    pub app: String,
    pub display_name: String,
    pub installed: bool,
    pub enabled: bool,
    pub shim_active: bool,
    pub transcode_dir: String,
    pub restart_required: bool,
    pub env_access_issue: Option<String>,
    pub shim_access_issue: Option<String>,
    pub running_ffmpeg: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParityTestResultView {
    pub link_id: String,
    pub ok: bool,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeConfigResponse {
    pub enabled: bool,
    /// Empty from servers that only offloaded Jellyfin.
    pub apps: Vec<TranscodeAppView>,
    pub worker_service_enabled: bool,
    pub worker_service_active: bool,
    pub dispatcher_active: bool,
    pub dispatcher_socket: String,
    pub shim_installed: bool,
    pub shim_path: String,
    pub jellyfin_dropin_enabled: bool,
    pub jellyfin_reported_ffmpeg: Option<String>,
    /// ffmpeg path the running Jellyfin process was started with.
    pub jellyfin_running_ffmpeg: Option<String>,
    /// Why the `jellyfin` user cannot execute the shim, when it cannot.
    pub shim_access_issue: Option<String>,
    /// Transcode environment file path configured for the shim/worker, when transcoding is configured.
    pub transcode_env_path: Option<String>,
    /// Legacy top-level mirror of why `transcode.env` cannot be read (populated from the Jellyfin
    /// app entry or worker-only env readability check).
    pub transcode_env_access_issue: Option<String>,
    /// `true` when the managed drop-in is up to date on disk but Jellyfin still runs another ffmpeg
    /// and only needs a restart to activate the shim.
    pub jellyfin_restart_required: bool,
    pub api_restart_scheduled: bool,
    /// `remote_first`, `local_first` or `balanced`; newer servers may add values.
    pub dispatch_policy: String,
    /// Cap on concurrent local hardware (GPU) jobs on the controller. `0` when the server predates it.
    pub local_max_jobs: i64,
    /// Cap on concurrent local software (CPU) jobs on the controller, including Live TV. `0` when
    /// the server predates it.
    pub local_max_cpu_jobs: i64,
    /// Total live local jobs (GPU + CPU).
    pub local_active_jobs: usize,
    /// `None` when the server predates separate GPU and CPU counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_active_gpu_jobs: Option<usize>,
    /// `None` when the server predates separate GPU and CPU counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_active_cpu_jobs: Option<usize>,
    pub local: LocalTranscodeInfoView,
    pub workers: Vec<TranscodeWorkerView>,
    pub recent_jobs: Vec<TranscodeJobView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parity_result: Option<ParityTestResultView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateTranscodeWorkerRequest {
    pub link_id: String,
    pub enabled: bool,
    pub weight: i64,
    pub max_jobs: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateTranscodeAppRequest {
    pub enabled: bool,
}

/// Body of `PUT /admin/peers/transcode`; absent fields keep their current value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateTranscodeConfigRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jellyfin_dropin_enabled: Option<bool>,
    /// Keyed by [`TranscodeAppId`](crate::transcode_apps::TranscodeAppId) name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<BTreeMap<String, UpdateTranscodeAppRequest>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_service_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_max_jobs: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_max_cpu_jobs: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workers: Option<Vec<UpdateTranscodeWorkerRequest>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_parity_test_link_id: Option<String>,
}

#[cfg(test)]
mod tests;
