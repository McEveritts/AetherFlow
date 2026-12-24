//! JSON bodies of the network API, shared by the server and the dashboard:
//! WireGuard, Tailscale, Outline, external access and traffic per app.
//!
//! The dashboard also reads other AetherFlow servers, which may run older or
//! newer releases. A missing field therefore takes its default and an unknown
//! one is ignored. Two kinds of field are required, because a page without them
//! would look empty instead of broken: the list in a list response, and the ID
//! of a row. Every release since v4.0.0 has sent both.
//!
//! Private keys and links that grant access are [`SecretString`]s. `Debug`
//! prints them as `[REDACTED]`.

use crate::{AppIngressConfig, SecretString};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A string enum that keeps values this release does not know, so that a newer
/// server's state survives a round trip and can still be shown.
macro_rules! open_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident = $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $name {
            $($(#[$variant_meta])* $variant,)+
            /// A value from another release, or empty if the field was missing.
            Other(String),
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $text,)+
                    Self::Other(text) => text,
                }
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::Other(String::new())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                Ok(match text.as_str() {
                    $($text => Self::$variant,)+
                    _ => Self::Other(text),
                })
            }
        }
    };
}

/// For `Option<Option<T>>`: `None` is a missing field and `Some(None)` is null.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

fn null_as_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn expose<S: Serializer>(secret: &SecretString, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.expose_secret())
}

fn expose_some<S: Serializer>(
    secret: &Option<SecretString>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match secret {
        Some(secret) => expose(secret, serializer),
        None => serializer.serialize_none(),
    }
}

/// The body of a change that returns nothing but a confirmation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkMessage {
    pub message: String,
}

/// `GET /api/v1/admin/network/status`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkStatus {
    pub platform: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner_available: Option<bool>,
    pub checked_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wireguard_available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailscale_available: Option<bool>,
    pub wireguard: WireGuardStatus,
    pub tailscale: TailscaleStatus,
}

open_enum! {
    WireGuardState {
        NotInstalled = "not_installed",
        /// Installed, but there is no `/etc/wireguard/wg0.conf` and no interface.
        Unconfigured = "unconfigured",
        Stopped = "stopped",
        Running = "running",
        Error = "error",
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WireGuardStatus {
    pub installed: bool,
    pub state: WireGuardState,
    pub interface: String,
    pub public_key: String,
    pub listen_port: String,
    pub address: Vec<String>,
    pub peers: Vec<WireGuardPeer>,
    /// What systemd says about the service, for example `active`.
    pub service_state: String,
    pub config_available: bool,
    /// Missing without a configuration. Null when every address is taken.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub next_ip: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireGuardPeer {
    pub public_key: String,
    #[serde(default)]
    pub name: String,
    /// False for a peer that is on the interface but not in the configuration.
    #[serde(default)]
    pub persistent: bool,
    /// Comma-separated.
    #[serde(default)]
    pub allowed_ips: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub persistent_keepalive: u16,
    /// Unix seconds as text, the way `wg` prints them. `0` means never.
    #[serde(default)]
    pub latest_handshake: String,
    /// Bytes as text.
    #[serde(default)]
    pub transfer_rx: String,
    /// Bytes as text.
    #[serde(default)]
    pub transfer_tx: String,
    #[serde(default)]
    pub active: bool,
}

/// `GET /api/v1/admin/network/wireguard/peers`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireGuardPeerList {
    pub peers: Vec<WireGuardPeer>,
}

/// Body of `POST /api/v1/admin/network/wireguard/peers`, and of `PUT` on one
/// peer. For a new peer, an empty `allowed_ips` lets the server pick an address.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WireGuardPeerRequest {
    pub public_key: String,
    pub name: String,
    pub allowed_ips: String,
    pub endpoint: String,
    pub persistent_keepalive: Option<u16>,
}

/// The answer to creating, changing or removing a peer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WireGuardPeerChange {
    pub message: String,
    /// Null after a removal.
    pub peer: Option<WireGuardPeer>,
}

/// `POST /api/v1/admin/network/wireguard/keygen`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireGuardKeyPair {
    #[serde(serialize_with = "expose")]
    pub private_key: SecretString,
    pub public_key: String,
}

open_enum! {
    TailscaleState {
        NotInstalled = "not_installed",
        Stopped = "stopped",
        NeedsLogin = "needs_login",
        NeedsApproval = "needs_approval",
        Running = "running",
        Error = "error",
    }
}

/// `GET /api/v1/admin/network/tailscale/status` and `…/tailscale/routes`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TailscaleStatus {
    pub installed: bool,
    pub state: TailscaleState,
    /// Tailscale's own name for the state, for example `NeedsLogin`.
    pub backend_state: String,
    #[serde(rename = "self")]
    pub self_node: Option<TailscaleNode>,
    pub peers: Vec<TailscaleNode>,
    pub magic_dns: bool,
    /// Missing up to v4.0.4, and when the runner is down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub magic_dns_suffix: Option<String>,
    /// Missing up to v4.0.4, and when the runner is down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub health: Vec<String>,
    pub advertised_routes: Vec<String>,
    /// Missing up to v4.0.4, and when Tailscale does not say what was approved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_routes: Option<Vec<String>>,
    pub accept_routes: bool,
    pub advertise_exit_node: bool,
    pub exit_node: String,
    pub exit_node_allow_lan_access: bool,
    pub route_approval: String,
    /// What systemd says about the service, for example `active`.
    pub service_state: String,
    /// Null when this server is not in a tailnet.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub tailnet_name: Option<Option<String>>,
    /// Whoever opens this link can add this server to their tailnet.
    #[serde(
        serialize_with = "expose_some",
        skip_serializing_if = "Option::is_none"
    )]
    pub auth_url: Option<SecretString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

open_enum! {
    TailscaleConnection {
        Direct = "direct",
        Relay = "relay",
    }
}

/// This server or one of its peers in the tailnet. Times are RFC 3339 text, and
/// empty when Tailscale does not know them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TailscaleNode {
    pub id: String,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub dns_name: String,
    #[serde(default)]
    pub tailscale_ip: String,
    #[serde(default)]
    pub tailscale_ips: Vec<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub exit_node: bool,
    #[serde(default)]
    pub exit_node_option: bool,
    #[serde(default)]
    pub rx_bytes: u64,
    #[serde(default)]
    pub tx_bytes: u64,
    /// Releases up to v4.0.4 send null here for a node without the time.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub last_seen: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// This field and those below are missing up to v4.0.4.
    #[serde(default)]
    pub connection: TailscaleConnection,
    #[serde(default)]
    pub relay: String,
    #[serde(default)]
    pub last_handshake: String,
    #[serde(default)]
    pub key_expiry: String,
    #[serde(default)]
    pub key_expired: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub primary_routes: Vec<String>,
}

/// `GET /api/v1/admin/network/tailscale/peers`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TailscalePeerList {
    pub peers: Vec<TailscaleNode>,
}

/// Body of `POST /api/v1/admin/network/tailscale/connect`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TailscaleConnectRequest {
    pub reauth: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TailscaleConnectResponse {
    pub message: String,
    pub backend_state: Option<String>,
    /// Whoever opens this link can add this server to their tailnet.
    #[serde(
        serialize_with = "expose_some",
        skip_serializing_if = "Option::is_none"
    )]
    pub auth_url: Option<SecretString>,
}

/// Body of `POST /api/v1/admin/network/tailscale/routes`. An empty list stops
/// advertising routes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TailscaleRoutesRequest {
    pub routes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleRoutesResponse {
    #[serde(default)]
    pub message: String,
    /// The routes as saved, with host bits cleared.
    pub routes: Vec<String>,
}

/// Body of `POST /api/v1/admin/network/tailscale/settings`. A missing field
/// leaves that setting alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TailscaleSettingsRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept_routes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advertise_exit_node: Option<bool>,
    /// Empty to stop using an exit node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_node_allow_lan_access: Option<bool>,
}

/// Body of `POST /api/v1/admin/network/{provider}/service`: `start`, `stop` or
/// `restart`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkServiceRequest {
    pub action: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkServiceResponse {
    pub message: String,
    pub service_state: String,
}

/// `GET /api/v1/admin/network/diagnostics?provider=`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkDiagnostics {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub service_state: String,
    #[serde(default)]
    pub logs: String,
    pub checks: Vec<NetworkCheck>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkCheck {
    pub name: String,
    #[serde(default)]
    pub detail: String,
    /// Missing when the check only informs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

/// `GET /api/v1/admin/network/outline/status`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutlineStatus {
    pub installed: bool,
    /// What systemd says about the service, for example `active`.
    pub service_state: String,
    pub configured: bool,
    /// Null unless the Outline server answered.
    pub server: Option<OutlineServer>,
    pub key_count: Option<u64>,
    pub transfer_30d_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutlineServer {
    pub name: String,
    pub server_id: String,
    pub version: String,
    pub created_at: String,
    pub hostname_for_access_keys: String,
    pub port_for_new_access_keys: u16,
    pub metrics_enabled: bool,
    /// The limit of a key that has none of its own. Null means no limit.
    pub access_key_data_limit_bytes: Option<u64>,
}

/// An access key without its access link, which has its own endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineKey {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub method: String,
    /// Null means no limit.
    #[serde(default)]
    pub data_limit_bytes: Option<u64>,
    #[serde(default)]
    pub transfer_30d_bytes: Option<u64>,
}

/// `GET /api/v1/admin/network/outline/keys`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineKeyList {
    pub keys: Vec<OutlineKey>,
}

/// Body of `POST /api/v1/admin/network/outline/keys`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutlineCreateKey {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The answer to creating a key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineCreatedKey {
    pub key: OutlineKey,
    #[serde(serialize_with = "expose")]
    pub access_url: SecretString,
    /// A code, for example `OUTLINE_RENAME_FAILED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Body of `PUT /api/v1/admin/network/outline/keys/{id}`. A missing field stays
/// as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutlineUpdateKey {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Null removes the limit.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub data_limit_bytes: Option<Option<u64>>,
}

/// The answer to changing a key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineUpdatedKey {
    pub key: OutlineKeyFields,
    /// The change was saved, but the key could not be read again, so `key` has
    /// only the ID and what was changed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// A code, for example `OUTLINE_READBACK_FAILED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// An [`OutlineKey`] of which the server may have sent only some fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineKeyFields {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_limit_bytes: Option<Option<u64>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub transfer_30d_bytes: Option<Option<u64>>,
}

impl OutlineKeyFields {
    /// Writes the fields the server sent over `key` and leaves the others.
    pub fn apply_to(self, key: &mut OutlineKey) {
        let Self {
            id,
            name,
            port,
            method,
            data_limit_bytes,
            transfer_30d_bytes,
        } = self;
        key.id = id;
        if let Some(name) = name {
            key.name = name;
        }
        if let Some(port) = port {
            key.port = port;
        }
        if let Some(method) = method {
            key.method = method;
        }
        if let Some(limit) = data_limit_bytes {
            key.data_limit_bytes = limit;
        }
        if let Some(transfer) = transfer_30d_bytes {
            key.transfer_30d_bytes = transfer;
        }
    }
}

impl From<OutlineKey> for OutlineKeyFields {
    fn from(key: OutlineKey) -> Self {
        let OutlineKey {
            id,
            name,
            port,
            method,
            data_limit_bytes,
            transfer_30d_bytes,
        } = key;
        Self {
            id,
            name: Some(name),
            port: Some(port),
            method: Some(method),
            data_limit_bytes: Some(data_limit_bytes),
            transfer_30d_bytes: Some(transfer_30d_bytes),
        }
    }
}

/// `POST /api/v1/admin/network/outline/keys/{id}/access-url`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineAccessUrl {
    #[serde(serialize_with = "expose")]
    pub access_url: SecretString,
}

/// How one app is reachable from the internet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngressConfig {
    pub app_name: String,
    #[serde(default)]
    pub public_domain: String,
    #[serde(default)]
    pub external_access_enabled: bool,
    #[serde(default)]
    pub listen_port: i32,
    #[serde(default)]
    pub tls_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

impl From<AppIngressConfig> for IngressConfig {
    fn from(config: AppIngressConfig) -> Self {
        let AppIngressConfig {
            app_name,
            public_domain,
            external_access_enabled,
            listen_port,
            tls_enabled,
            created_at,
            updated_at,
        } = config;
        Self {
            app_name,
            public_domain,
            external_access_enabled,
            listen_port,
            tls_enabled,
            created_at: Some(created_at),
            updated_at: Some(updated_at),
        }
    }
}

/// `GET /api/v1/admin/ingress/configs`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngressConfigList {
    pub configs: Vec<IngressConfig>,
}

/// Body of `PUT /api/v1/admin/ingress/apps/{app}`. A missing field stays as it
/// is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IngressUpdateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_domain: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_access_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listen_port: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngressUpdateResponse {
    #[serde(default)]
    pub message: String,
    pub config: IngressConfig,
}

open_enum! {
    /// Whether this server measures traffic per app.
    AppTrafficStatus {
        /// No sample has returned counters yet.
        Starting = "starting",
        Active = "active",
        /// The kernel or container does not allow the measurement.
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        /// Turned off with `AF_APP_NETWORK_ACCOUNTING=false`.
        Disabled = "disabled",
    }
}

/// `GET /api/v1/auth/system/network/apps?days=`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppTrafficReport {
    #[serde(default)]
    pub days: i64,
    #[serde(default)]
    pub status: AppTrafficStatus,
    /// RFC 3339. Null before the first sample.
    #[serde(default)]
    pub measured_since: Option<String>,
    pub apps: Vec<AppTraffic>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppTraffic {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub rx_bytes: i64,
    #[serde(default)]
    pub tx_bytes: i64,
    /// Null without a recent sample.
    #[serde(default)]
    pub rx_bytes_sec: Option<f64>,
    /// Null without a recent sample.
    #[serde(default)]
    pub tx_bytes_sec: Option<f64>,
}

#[cfg(test)]
#[path = "api_network_tests.rs"]
mod tests;
