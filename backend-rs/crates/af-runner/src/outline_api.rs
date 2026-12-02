//! Outline VPN (Shadowbox) local management API client and runner handlers.
//!
//! All requests connect exclusively to `127.0.0.1:{api_port}` over TLS and pin
//! the peer leaf certificate's DER SHA-256 to `certSha256` from the root-only
//! `/etc/outlinevpn/manager-config.json` BEFORE sending any HTTP request bytes
//! (the secret management path prefix travels in the HTTP request line).

use crate::outline_manager::{
    read_parsed_outline_manager_config_at, ParsedOutlineManagerConfig, OUTLINE_MANAGER_CONFIG_PATH,
};
use crate::*;
use chrono::{DateTime, Utc};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::{DigitallySignedStruct, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use tokio_rustls::TlsConnector;

pub(crate) const OUTLINE_SERVICE_UNIT: &str = "af-outlinevpn.service";
pub(crate) const OUTLINE_UNIT_PATH: &str = "/etc/systemd/system/af-outlinevpn.service";
pub(crate) const OUTLINE_RUNTIME_PATH: &str = "/opt/outlinevpn/app/main.js";

pub const OUTLINE_NOT_INSTALLED: &str = "OUTLINE_NOT_INSTALLED";
pub const OUTLINE_NOT_CONFIGURED: &str = "OUTLINE_NOT_CONFIGURED";
pub const OUTLINE_NOT_SUPPORTED: &str = "OUTLINE_NOT_SUPPORTED";
pub const OUTLINE_KEY_NOT_FOUND: &str = "OUTLINE_KEY_NOT_FOUND";
pub const OUTLINE_UNAVAILABLE: &str = "OUTLINE_UNAVAILABLE";
pub const OUTLINE_API_ERROR: &str = "OUTLINE_API_ERROR";
pub const INVALID_OUTLINE_REQUEST: &str = "INVALID_OUTLINE_REQUEST";
pub const OUTLINE_RENAME_FAILED: &str = "OUTLINE_RENAME_FAILED";
pub const OUTLINE_READBACK_FAILED: &str = "OUTLINE_READBACK_FAILED";

pub const OUTLINE_MAX_NAME_CHARS: usize = 100;
pub const OUTLINE_MAX_LIMIT_BYTES: u64 = 9_007_199_254_740_991;
pub const OUTLINE_MAX_ACCESS_URL_LEN: usize = 2048;

/// Per-call timeout for each local Shadowbox HTTPS request and `systemctl is-active`.
const OUTLINE_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// Overall deadline for Outline read operations (`status`, `list`, `reveal`).
pub const OUTLINE_RUNNER_READ_DEADLINE: Duration = Duration::from_secs(12);
/// Pre-send deadline for Outline mutations: bounds ONLY mutex acquisition, config read,
/// and `systemctl is-active` before any Shadowbox mutation request is sent. Once a mutating
/// request has been sent, it is allowed to finish (each HTTP call bounded by
/// `OUTLINE_HTTP_TIMEOUT`).
pub const OUTLINE_RUNNER_PRE_SEND_DEADLINE: Duration = Duration::from_secs(10);
/// Best-effort cap for post-update key read-back (key fetch + optional transfer metrics).
/// Expiry degrades to `200 OK` with a partial key response and `OUTLINE_READBACK_FAILED`.
pub const OUTLINE_READBACK_TIMEOUT: Duration = Duration::from_secs(3);
/// Best-effort cap for optional transfer metrics during post-update read-back.
const OUTLINE_UPDATE_METRICS_TIMEOUT: Duration = Duration::from_secs(2);
/// Worst-case runner wall-clock time for any Outline mutation:
/// - Create: pre-send (10 s) + POST access-keys (5 s) + optional rename (5 s) = 20 s
/// - Update: pre-send (10 s) + rename (5 s) + data-limit (5 s) + read-back cap (3 s) = 23 s
/// - Delete: pre-send (10 s) + DELETE access-keys/{id} (5 s) = 15 s
///
/// Maximum mutation worst case = 23 s.
pub const OUTLINE_RUNNER_MUTATION_WORST_CASE: Duration = Duration::from_secs(23);
/// API -> runner UDS dispatch timeout for Outline reads (strictly above 12 s read deadline).
pub const OUTLINE_DISPATCH_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// API -> runner UDS dispatch timeout for Outline mutations (strictly above 23 s worst case:
/// 23 s + 5 s headroom = 28 s).
pub const OUTLINE_DISPATCH_MUTATION_TIMEOUT: Duration = Duration::from_secs(28);
const OUTLINE_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

static OUTLINE_KEY_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("valid Outline key id pattern"));

static OUTLINE_MUTATION_MUTEX: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutlineRunnerError {
    #[error("Outline VPN is not installed")]
    NotInstalled,
    #[error("{0}")]
    NotConfigured(String),
    #[error("Outline management is not available on this server. Update AetherFlow to manage access keys.")]
    NotSupported,
    #[error("Outline access key not found")]
    KeyNotFound,
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    ApiError(String),
    #[error("{0}")]
    InvalidRequest(String),
}

impl OutlineRunnerError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotInstalled => OUTLINE_NOT_INSTALLED,
            Self::NotConfigured(_) => OUTLINE_NOT_CONFIGURED,
            Self::NotSupported => OUTLINE_NOT_SUPPORTED,
            Self::KeyNotFound => OUTLINE_KEY_NOT_FOUND,
            Self::Unavailable(_) => OUTLINE_UNAVAILABLE,
            Self::ApiError(_) => OUTLINE_API_ERROR,
            Self::InvalidRequest(_) => INVALID_OUTLINE_REQUEST,
        }
    }

    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::NotInstalled
            | Self::NotConfigured(_)
            | Self::NotSupported
            | Self::KeyNotFound => StatusCode::NOT_FOUND,
            Self::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::ApiError(_) => StatusCode::BAD_GATEWAY,
            Self::InvalidRequest(_) => StatusCode::BAD_REQUEST,
        }
    }

    fn encode_for_runner(&self) -> String {
        format!("{}: {}", self.code(), self)
    }

    fn decode_from_runner(raw: &str) -> Self {
        let (code, detail) = raw
            .split_once(':')
            .map(|(c, d)| (c.trim(), d.trim()))
            .unwrap_or((raw.trim(), ""));
        let non_empty = |fallback: &str| {
            if detail.is_empty() {
                fallback.to_string()
            } else {
                detail.to_string()
            }
        };
        match code {
            OUTLINE_NOT_INSTALLED => Self::NotInstalled,
            OUTLINE_NOT_CONFIGURED => {
                Self::NotConfigured(non_empty("Outline VPN is not configured"))
            }
            OUTLINE_NOT_SUPPORTED => Self::NotSupported,
            OUTLINE_KEY_NOT_FOUND => Self::KeyNotFound,
            OUTLINE_UNAVAILABLE => Self::Unavailable(non_empty("Outline VPN is unavailable")),
            OUTLINE_API_ERROR => Self::ApiError(non_empty("Outline management API error")),
            INVALID_OUTLINE_REQUEST => Self::InvalidRequest(non_empty("Invalid Outline request")),
            _ => Self::Unavailable("Outline VPN request failed".to_string()),
        }
    }
}

/// Error returned by an Outline key update, carrying whether an initial rename
/// succeeded on Shadowbox before a subsequent data-limit call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineUpdateError {
    pub error: OutlineRunnerError,
    pub rename_applied: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineServerInfo {
    pub name: String,
    pub server_id: String,
    pub version: String,
    pub created_at: String,
    pub hostname_for_access_keys: String,
    pub port_for_new_access_keys: u16,
    pub metrics_enabled: bool,
    pub access_key_data_limit_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineStatusResponse {
    pub installed: bool,
    pub service_state: String,
    pub configured: bool,
    pub server: Option<OutlineServerInfo>,
    pub key_count: Option<u64>,
    pub transfer_30d_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineAccessKey {
    pub id: String,
    pub name: String,
    pub port: u16,
    pub method: String,
    pub data_limit_bytes: Option<u64>,
    pub transfer_30d_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineKeysResponse {
    pub keys: Vec<OutlineAccessKey>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineCreateKeyResponse {
    pub key: OutlineAccessKey,
    pub access_url: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub warning: Option<String>,
}

impl std::fmt::Debug for OutlineCreateKeyResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutlineCreateKeyResponse")
            .field("key", &self.key)
            .field("access_url", &"<redacted>")
            .field("warning", &self.warning)
            .finish()
    }
}

/// Minimal key payload returned when an update succeeded on Shadowbox but
/// post-update read-back failed (`OUTLINE_READBACK_FAILED`). Carries only `id`
/// and the fields that were actually changed — never invents untouched fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlinePartialAccessKey {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub data_limit_bytes: Option<Option<u64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum OutlineKeyResult {
    Full(OutlineAccessKey),
    Partial(OutlinePartialAccessKey),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineKeyResponse {
    pub key: OutlineKeyResult,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub warning: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineAccessUrlResponse {
    pub access_url: String,
}

impl std::fmt::Debug for OutlineAccessUrlResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutlineAccessUrlResponse")
            .field("access_url", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutlineMessageResponse {
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutlineCreateKeyRequest {
    #[serde(default)]
    pub name: Option<String>,
}

fn deserialize_double_option<'de, D>(deserializer: D) -> Result<Option<Option<u64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<u64>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutlineUpdateKeyRequest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub data_limit_bytes: Option<Option<u64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutlineKeyIdRequest {
    pub id: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Input & Output Validation
// ─────────────────────────────────────────────────────────────────────────────

pub fn validate_outline_key_id(id: &str) -> Result<&str, OutlineRunnerError> {
    if !OUTLINE_KEY_ID_RE.is_match(id) {
        return Err(OutlineRunnerError::InvalidRequest(
            "Key ID must be 1 to 64 letters, digits, hyphens, or underscores".into(),
        ));
    }
    Ok(id)
}

pub fn validate_outline_key_name(raw: &str) -> Result<String, OutlineRunnerError> {
    if raw.chars().any(char::is_control) {
        return Err(OutlineRunnerError::InvalidRequest(
            "Key name cannot contain control characters".into(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.chars().count() > OUTLINE_MAX_NAME_CHARS {
        return Err(OutlineRunnerError::InvalidRequest(format!(
            "Key name must be at most {OUTLINE_MAX_NAME_CHARS} characters"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn validate_outline_data_limit(bytes: Option<u64>) -> Result<Option<u64>, OutlineRunnerError> {
    if let Some(limit) = bytes {
        if limit > OUTLINE_MAX_LIMIT_BYTES {
            return Err(OutlineRunnerError::InvalidRequest(format!(
                "Data limit must be between 0 and {OUTLINE_MAX_LIMIT_BYTES} bytes"
            )));
        }
    }
    Ok(bytes)
}

pub fn validate_outline_access_url(url: &str) -> Result<String, OutlineRunnerError> {
    if !url.starts_with("ss://")
        || url.len() <= 5
        || url.len() > OUTLINE_MAX_ACCESS_URL_LEN
        || url.chars().any(char::is_control)
    {
        return Err(OutlineRunnerError::ApiError(
            "Outline server returned an invalid access URL".into(),
        ));
    }
    Ok(url.to_string())
}

// ─────────────────────────────────────────────────────────────────────────────
// Pinned-Certificate TLS Client (Verifies DER SHA-256 Before Any HTTP Bytes)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug)]
struct PinnedSha256Verifier {
    expected_sha256: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl PinnedSha256Verifier {
    fn new(expected_sha256: [u8; 32]) -> Self {
        Self {
            expected_sha256,
            provider: Arc::new(rustls::crypto::ring::default_provider()),
        }
    }

    fn matches_expected(&self, der: &[u8]) -> bool {
        let digest = Sha256::digest(der);
        let mut diff = 0u8;
        for (a, b) in digest.iter().zip(self.expected_sha256.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

impl ServerCertVerifier for PinnedSha256Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.matches_expected(end_entity.as_ref()) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct OutlineShadowboxClient {
    port: u16,
    api_prefix: String,
    connector: TlsConnector,
}

impl OutlineShadowboxClient {
    fn new(config: ParsedOutlineManagerConfig) -> Result<Self, OutlineRunnerError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = Arc::new(PinnedSha256Verifier::new(config.cert_sha256));
        let tls_config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| {
                OutlineRunnerError::Unavailable("Failed to configure TLS for Outline API".into())
            })?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        Ok(Self {
            port: config.port,
            api_prefix: config.api_prefix,
            connector: TlsConnector::from(Arc::new(tls_config)),
        })
    }

    async fn request_raw(
        &self,
        method: hyper::Method,
        endpoint: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Vec<u8>), OutlineRunnerError> {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let uri = format!("{}/{}", self.api_prefix, endpoint.trim_start_matches('/'));
        let host_header = format!("127.0.0.1:{}", self.port);
        let payload_bytes = match body {
            Some(v) => serde_json::to_vec(&v).map_err(|_| {
                OutlineRunnerError::InvalidRequest("Failed to serialize Outline request".into())
            })?,
            None => Vec::new(),
        };
        let has_body = !payload_bytes.is_empty();
        let connector = self.connector.clone();

        let fut = async move {
            let tcp = tokio::net::TcpStream::connect(addr).await.map_err(|_| {
                OutlineRunnerError::Unavailable("Outline management API is unreachable".into())
            })?;
            let server_name = ServerName::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST).into());
            // Pinning happens inside the TLS handshake BEFORE any HTTP bytes are constructed or sent.
            let tls_stream = connector.connect(server_name, tcp).await.map_err(|err| {
                let is_pin_mismatch = err.get_ref().is_some_and(|inner| {
                    inner.downcast_ref::<rustls::Error>().is_some_and(|e| {
                        matches!(
                            e,
                            rustls::Error::InvalidCertificate(
                                rustls::CertificateError::ApplicationVerificationFailure
                            )
                        )
                    })
                });
                if is_pin_mismatch {
                    tracing::warn!("outline management api certificate fingerprint mismatch");
                    OutlineRunnerError::Unavailable(
                        "Outline management API certificate fingerprint mismatch".into(),
                    )
                } else {
                    tracing::warn!("outline management api tls handshake failed");
                    OutlineRunnerError::Unavailable(
                        "Outline management API TLS handshake failed".into(),
                    )
                }
            })?;

            let io = TokioIo::new(tls_stream);
            let (mut sender, conn) =
                hyper::client::conn::http1::handshake(io)
                    .await
                    .map_err(|_| {
                        OutlineRunnerError::Unavailable(
                            "Outline management API connection failed".into(),
                        )
                    })?;
            tokio::spawn(async move {
                let _ = conn.await;
            });

            let mut builder = hyper::Request::builder()
                .method(method)
                .uri(&uri)
                .header("Host", host_header)
                .header("Connection", "close");
            if has_body {
                builder = builder.header("Content-Type", "application/json");
            }
            let req = builder
                .body(Full::new(Bytes::from(payload_bytes)))
                .map_err(|_| {
                    OutlineRunnerError::InvalidRequest(
                        "Failed to build Outline HTTP request".into(),
                    )
                })?;

            let resp = sender.send_request(req).await.map_err(|_| {
                OutlineRunnerError::Unavailable("Outline management API request failed".into())
            })?;
            let status = resp.status();
            let collected = Limited::new(resp.into_body(), OUTLINE_MAX_RESPONSE_BYTES)
                .collect()
                .await
                .map_err(|_| {
                    OutlineRunnerError::ApiError(
                        "Outline management API response was unreadable or too large".into(),
                    )
                })?
                .to_bytes();
            Ok((status, collected.to_vec()))
        };

        tokio::time::timeout(OUTLINE_HTTP_TIMEOUT, fut)
            .await
            .map_err(|_| {
                tracing::warn!("outline management api request timed out");
                OutlineRunnerError::Unavailable("Outline management API timed out".into())
            })?
    }

    fn api_status_error(status: StatusCode) -> OutlineRunnerError {
        tracing::warn!(
            status = status.as_u16(),
            "outline management api returned error status"
        );
        OutlineRunnerError::ApiError(format!(
            "Outline management API returned HTTP {}",
            status.as_u16()
        ))
    }

    async fn get_server(&self) -> Result<OutlineServerInfo, OutlineRunnerError> {
        let (status, bytes) = self.request_raw(hyper::Method::GET, "server", None).await?;
        if status != StatusCode::OK {
            return Err(Self::api_status_error(status));
        }
        let raw: Value = serde_json::from_slice(&bytes).map_err(|_| {
            tracing::warn!("outline server response was invalid json");
            OutlineRunnerError::ApiError("Outline server response was invalid JSON".into())
        })?;
        parse_server_info(&raw)
    }

    async fn get_transfer_metrics(&self) -> Option<HashMap<String, u64>> {
        let (status, bytes) = self
            .request_raw(hyper::Method::GET, "metrics/transfer", None)
            .await
            .ok()?;
        if status != StatusCode::OK {
            tracing::warn!(
                status = status.as_u16(),
                "outline transfer metrics endpoint returned error status"
            );
            return None;
        }
        let raw: Value = serde_json::from_slice(&bytes).ok()?;
        parse_transfer_metrics(&raw)
    }

    async fn get_access_keys_raw(&self) -> Result<Vec<Value>, OutlineRunnerError> {
        let (status, bytes) = self
            .request_raw(hyper::Method::GET, "access-keys", None)
            .await?;
        if status != StatusCode::OK {
            return Err(Self::api_status_error(status));
        }
        let raw: Value = serde_json::from_slice(&bytes).map_err(|_| {
            tracing::warn!("outline access keys response was invalid json");
            OutlineRunnerError::ApiError("Outline access keys response was invalid JSON".into())
        })?;
        raw.get("accessKeys")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| {
                tracing::warn!("outline access keys response missing accessKeys array");
                OutlineRunnerError::ApiError(
                    "Outline access keys response missing accessKeys".into(),
                )
            })
    }

    async fn get_access_key_raw_with_fallback(
        &self,
        id: &str,
    ) -> Result<Value, OutlineRunnerError> {
        let endpoint = format!("access-keys/{id}");
        let (status, bytes) = self
            .request_raw(hyper::Method::GET, &endpoint, None)
            .await?;
        if status == StatusCode::OK {
            let raw: Value = serde_json::from_slice(&bytes).map_err(|_| {
                tracing::warn!("outline access key response was invalid json");
                OutlineRunnerError::ApiError("Outline access key response was invalid JSON".into())
            })?;
            if raw.is_object() {
                return Ok(raw);
            }
            return Err(OutlineRunnerError::ApiError(
                "Outline access key response was invalid".into(),
            ));
        }
        // Older Shadowbox versions lack GET /access-keys/{id} and respond 404/405/501.
        if matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
        ) {
            let list = self.get_access_keys_raw().await?;
            return list
                .into_iter()
                .find(|entry| key_id_from_value(entry).as_deref() == Some(id))
                .ok_or(OutlineRunnerError::KeyNotFound);
        }
        Err(Self::api_status_error(status))
    }

    async fn create_access_key(
        &self,
        name: Option<String>,
    ) -> Result<OutlineCreateKeyResponse, OutlineRunnerError> {
        let (status, bytes) = self
            .request_raw(hyper::Method::POST, "access-keys", None)
            .await?;
        if status != StatusCode::CREATED && status != StatusCode::OK {
            return Err(Self::api_status_error(status));
        }
        let raw: Value = serde_json::from_slice(&bytes).map_err(|_| {
            tracing::warn!("outline key creation response was invalid json");
            OutlineRunnerError::ApiError("Outline key creation response was invalid JSON".into())
        })?;
        let access_url = raw
            .get("accessUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                OutlineRunnerError::ApiError(
                    "Outline key creation response missing accessUrl".into(),
                )
            })?;
        let access_url = validate_outline_access_url(access_url)?;
        let mut key = sanitize_access_key(&raw, None)?;
        validate_outline_key_id(&key.id)?;

        let mut warning = None;
        if let Some(name) = name {
            if !name.is_empty() {
                match self.rename_access_key(&key.id, &name).await {
                    Ok(()) => key.name = name,
                    Err(_) => {
                        tracing::warn!("outline follow-up key rename failed after key creation");
                        warning = Some(OUTLINE_RENAME_FAILED.to_string());
                    }
                }
            }
        }
        Ok(OutlineCreateKeyResponse {
            key,
            access_url,
            warning,
        })
    }

    async fn rename_access_key(&self, id: &str, name: &str) -> Result<(), OutlineRunnerError> {
        let endpoint = format!("access-keys/{id}/name");
        let (status, _) = self
            .request_raw(hyper::Method::PUT, &endpoint, Some(json!({ "name": name })))
            .await?;
        match status {
            StatusCode::NO_CONTENT | StatusCode::OK => Ok(()),
            StatusCode::NOT_FOUND => Err(OutlineRunnerError::KeyNotFound),
            _ => Err(Self::api_status_error(status)),
        }
    }

    async fn set_access_key_data_limit(
        &self,
        id: &str,
        bytes: u64,
    ) -> Result<(), OutlineRunnerError> {
        let endpoint = format!("access-keys/{id}/data-limit");
        let (status, _) = self
            .request_raw(
                hyper::Method::PUT,
                &endpoint,
                Some(json!({ "limit": { "bytes": bytes } })),
            )
            .await?;
        match status {
            StatusCode::NO_CONTENT | StatusCode::OK => Ok(()),
            StatusCode::NOT_FOUND => Err(OutlineRunnerError::KeyNotFound),
            _ => Err(Self::api_status_error(status)),
        }
    }

    async fn delete_access_key_data_limit(&self, id: &str) -> Result<(), OutlineRunnerError> {
        let endpoint = format!("access-keys/{id}/data-limit");
        let (status, _) = self
            .request_raw(hyper::Method::DELETE, &endpoint, None)
            .await?;
        match status {
            StatusCode::NO_CONTENT | StatusCode::OK => Ok(()),
            StatusCode::NOT_FOUND => Err(OutlineRunnerError::KeyNotFound),
            _ => Err(Self::api_status_error(status)),
        }
    }

    async fn delete_access_key(&self, id: &str) -> Result<(), OutlineRunnerError> {
        let endpoint = format!("access-keys/{id}");
        let (status, _) = self
            .request_raw(hyper::Method::DELETE, &endpoint, None)
            .await?;
        match status {
            StatusCode::NO_CONTENT | StatusCode::OK => Ok(()),
            StatusCode::NOT_FOUND => Err(OutlineRunnerError::KeyNotFound),
            _ => Err(Self::api_status_error(status)),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Sanitization & Parsing Helpers
// ─────────────────────────────────────────────────────────────────────────────

fn key_id_from_value(raw: &Value) -> Option<String> {
    match raw.get("id") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_data_limit(raw: &Value) -> Option<u64> {
    raw.get("bytes")
        .and_then(Value::as_u64)
        .filter(|&b| b <= OUTLINE_MAX_LIMIT_BYTES)
}

fn format_created_timestamp_ms(raw: Option<&Value>) -> String {
    let Some(ms) = raw.and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
    }) else {
        return String::new();
    };
    if ms <= 0 {
        return String::new();
    }
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_default()
}

pub(crate) fn parse_server_info(raw: &Value) -> Result<OutlineServerInfo, OutlineRunnerError> {
    let obj = raw.as_object().ok_or_else(|| {
        OutlineRunnerError::ApiError("Outline server response was not a JSON object".into())
    })?;
    let port = obj
        .get("portForNewAccessKeys")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(0);
    Ok(OutlineServerInfo {
        name: obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        server_id: obj
            .get("serverId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        version: obj
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        created_at: format_created_timestamp_ms(obj.get("createdTimestampMs")),
        hostname_for_access_keys: obj
            .get("hostnameForAccessKeys")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        port_for_new_access_keys: port,
        metrics_enabled: obj
            .get("metricsEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        access_key_data_limit_bytes: obj.get("accessKeyDataLimit").and_then(parse_data_limit),
    })
}

pub(crate) fn parse_transfer_metrics(raw: &Value) -> Option<HashMap<String, u64>> {
    let map = raw.get("bytesTransferredByUserId")?.as_object()?;
    let mut out = HashMap::with_capacity(map.len());
    for (id, value) in map {
        if let Some(bytes) = value.as_u64() {
            out.insert(id.clone(), bytes);
        } else if let Some(f) = value.as_f64().filter(|f| f.is_finite() && *f >= 0.0) {
            out.insert(id.clone(), f.round() as u64);
        }
    }
    Some(out)
}

/// Strictly copies only non-secret key metadata. `password` and `accessUrl` are
/// never copied into `OutlineAccessKey`.
pub(crate) fn sanitize_access_key(
    raw: &Value,
    transfer_map: Option<&HashMap<String, u64>>,
) -> Result<OutlineAccessKey, OutlineRunnerError> {
    let obj = raw.as_object().ok_or_else(|| {
        OutlineRunnerError::ApiError("Outline access key entry was not a JSON object".into())
    })?;
    let id = key_id_from_value(raw).ok_or_else(|| {
        OutlineRunnerError::ApiError("Outline access key entry missing id".into())
    })?;
    let port = obj
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(0);
    let data_limit_bytes = obj.get("dataLimit").and_then(parse_data_limit);
    let transfer_30d_bytes = transfer_map.map(|map| map.get(&id).copied().unwrap_or(0));
    Ok(OutlineAccessKey {
        id,
        name: obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        port,
        method: obj
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        data_limit_bytes,
        transfer_30d_bytes,
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Environment Resolution & Operations
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct OutlinePaths {
    unit_path: PathBuf,
    runtime_path: PathBuf,
    manager_config_path: PathBuf,
}

impl OutlinePaths {
    fn system() -> Self {
        Self {
            unit_path: PathBuf::from(OUTLINE_UNIT_PATH),
            runtime_path: PathBuf::from(OUTLINE_RUNTIME_PATH),
            manager_config_path: PathBuf::from(OUTLINE_MANAGER_CONFIG_PATH),
        }
    }

    fn is_installed_sync(&self) -> bool {
        self.unit_path.is_file() || self.runtime_path.is_file()
    }
}

async fn query_outline_service_state() -> String {
    let mut cmd = Command::new("systemctl");
    cmd.args(["is-active", OUTLINE_SERVICE_UNIT]);
    match crate::bounded_command::output(cmd, OUTLINE_HTTP_TIMEOUT, 4096).await {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if stdout.is_empty() {
                "unknown".to_string()
            } else {
                stdout
            }
        }
        Err(_) => "unknown".to_string(),
    }
}

async fn probe_installed_and_config(
    paths: &OutlinePaths,
) -> Result<Option<Result<ParsedOutlineManagerConfig, &'static str>>, OutlineRunnerError> {
    let paths = paths.clone();
    tokio::task::spawn_blocking(move || {
        if !paths.is_installed_sync() {
            return None;
        }
        Some(read_parsed_outline_manager_config_at(
            &paths.manager_config_path,
        ))
    })
    .await
    .map_err(|_| OutlineRunnerError::Unavailable("Failed to read Outline Manager config".into()))
}

async fn load_configured_client(
    paths: &OutlinePaths,
    service_state: Option<&str>,
) -> Result<OutlineShadowboxClient, OutlineRunnerError> {
    let Some(config_res) = probe_installed_and_config(paths).await? else {
        return Err(OutlineRunnerError::NotInstalled);
    };
    let config = config_res.map_err(|code| {
        if code == crate::OUTLINE_MANAGER_CONFIG_MISSING {
            OutlineRunnerError::NotConfigured(
                "Outline VPN has not written a Manager config; reinstall Outline VPN".into(),
            )
        } else {
            OutlineRunnerError::NotConfigured(
                "Outline VPN Manager config is invalid; reinstall Outline VPN".into(),
            )
        }
    })?;

    let state = match service_state {
        Some(s) => s.to_string(),
        None => query_outline_service_state().await,
    };
    if state != "active" {
        return Err(OutlineRunnerError::Unavailable(format!(
            "Outline VPN service is {state}"
        )));
    }
    OutlineShadowboxClient::new(config)
}

fn partial_outline_key(
    id: &str,
    name: Option<String>,
    data_limit_bytes: Option<Option<u64>>,
) -> OutlinePartialAccessKey {
    OutlinePartialAccessKey {
        id: id.to_string(),
        name,
        data_limit_bytes,
    }
}

async fn execute_outline_status_with(
    paths: &OutlinePaths,
    service_state: Option<&str>,
) -> OutlineStatusResponse {
    let probe = match probe_installed_and_config(paths).await {
        Ok(Some(config_res)) => config_res,
        Ok(None) => {
            return OutlineStatusResponse {
                installed: false,
                service_state: "not_installed".to_string(),
                configured: false,
                server: None,
                key_count: None,
                transfer_30d_bytes: None,
                error: None,
            };
        }
        Err(_) => {
            let state = match service_state {
                Some(s) => s.to_string(),
                None => query_outline_service_state().await,
            };
            return OutlineStatusResponse {
                installed: true,
                service_state: state,
                configured: false,
                server: None,
                key_count: None,
                transfer_30d_bytes: None,
                error: Some("Outline Manager config could not be read".to_string()),
            };
        }
    };

    let state = match service_state {
        Some(s) => s.to_string(),
        None => query_outline_service_state().await,
    };

    let config = match probe {
        Ok(cfg) => cfg,
        Err(code) => {
            let error = if code == crate::OUTLINE_MANAGER_CONFIG_MISSING {
                None
            } else {
                Some("Outline Manager config is invalid".to_string())
            };
            return OutlineStatusResponse {
                installed: true,
                service_state: state,
                configured: false,
                server: None,
                key_count: None,
                transfer_30d_bytes: None,
                error,
            };
        }
    };

    if state != "active" {
        return OutlineStatusResponse {
            installed: true,
            service_state: state,
            configured: true,
            server: None,
            key_count: None,
            transfer_30d_bytes: None,
            error: None,
        };
    }

    let client = match OutlineShadowboxClient::new(config) {
        Ok(c) => c,
        Err(err) => {
            return OutlineStatusResponse {
                installed: true,
                service_state: state,
                configured: true,
                server: None,
                key_count: None,
                transfer_30d_bytes: None,
                error: Some(err.to_string()),
            };
        }
    };

    let server = match client.get_server().await {
        Ok(s) => s,
        Err(err) => {
            return OutlineStatusResponse {
                installed: true,
                service_state: state,
                configured: true,
                server: None,
                key_count: None,
                transfer_30d_bytes: None,
                error: Some(err.to_string()),
            };
        }
    };

    let (keys_res, transfer_res) =
        tokio::join!(client.get_access_keys_raw(), client.get_transfer_metrics());

    let key_count = match keys_res {
        Ok(keys) => Some(
            keys.iter()
                .filter(|entry| {
                    key_id_from_value(entry)
                        .as_deref()
                        .is_some_and(|id| validate_outline_key_id(id).is_ok())
                })
                .count() as u64,
        ),
        Err(_) => None,
    };

    let transfer_30d_bytes = transfer_res.map(|map| {
        map.values()
            .copied()
            .fold(0u64, |acc, n| acc.saturating_add(n))
    });

    OutlineStatusResponse {
        installed: true,
        service_state: state,
        configured: true,
        server: Some(server),
        key_count,
        transfer_30d_bytes,
        error: None,
    }
}

async fn execute_outline_status_with_deadline(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    deadline: Duration,
) -> Result<OutlineStatusResponse, OutlineRunnerError> {
    tokio::time::timeout(deadline, execute_outline_status_with(paths, service_state))
        .await
        .map_err(|_| {
            tracing::warn!("outline runner status operation timed out");
            OutlineRunnerError::Unavailable("Outline operation timed out".into())
        })
}

async fn execute_outline_list_keys_with_deadline(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    deadline: Duration,
) -> Result<OutlineKeysResponse, OutlineRunnerError> {
    tokio::time::timeout(deadline, async {
        let client = load_configured_client(paths, service_state).await?;
        let (raw_keys_res, transfer_map) =
            tokio::join!(client.get_access_keys_raw(), client.get_transfer_metrics());
        let raw_keys = raw_keys_res?;
        let mut keys = Vec::with_capacity(raw_keys.len());
        let mut skipped_invalid_ids = 0usize;
        for entry in &raw_keys {
            let Some(id) = key_id_from_value(entry) else {
                skipped_invalid_ids += 1;
                continue;
            };
            if validate_outline_key_id(&id).is_err() {
                skipped_invalid_ids += 1;
                continue;
            }
            let key = sanitize_access_key(entry, transfer_map.as_ref())?;
            keys.push(key);
        }
        if skipped_invalid_ids > 0 {
            tracing::warn!(
                skipped = skipped_invalid_ids,
                "outline access key list skipped entries with invalid key ids"
            );
        }
        Ok(OutlineKeysResponse { keys })
    })
    .await
    .map_err(|_| {
        tracing::warn!("outline runner list keys operation timed out");
        OutlineRunnerError::Unavailable("Outline operation timed out".into())
    })?
}

async fn execute_outline_list_keys_with(
    paths: &OutlinePaths,
    service_state: Option<&str>,
) -> Result<OutlineKeysResponse, OutlineRunnerError> {
    execute_outline_list_keys_with_deadline(paths, service_state, OUTLINE_RUNNER_READ_DEADLINE)
        .await
}

async fn acquire_mutation_client(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    pre_send_deadline: Duration,
    op_name: &'static str,
) -> Result<(tokio::sync::MutexGuard<'static, ()>, OutlineShadowboxClient), OutlineRunnerError> {
    tokio::time::timeout(pre_send_deadline, async {
        let guard = OUTLINE_MUTATION_MUTEX.lock().await;
        let client = load_configured_client(paths, service_state).await?;
        Ok((guard, client))
    })
    .await
    .map_err(|_| {
        tracing::warn!(op = op_name, "outline runner mutation pre-send timed out");
        OutlineRunnerError::Unavailable("Outline operation timed out".into())
    })?
}

async fn execute_outline_create_key_with_deadline(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineCreateKeyRequest,
    pre_send_deadline: Duration,
) -> Result<OutlineCreateKeyResponse, OutlineRunnerError> {
    let validated_name = match req.name {
        Some(raw) => Some(validate_outline_key_name(&raw)?),
        None => None,
    };
    let (_guard, client) =
        acquire_mutation_client(paths, service_state, pre_send_deadline, "create").await?;
    // Pre-send finished; let the Shadowbox create (+ optional rename) finish under per-call 5 s timeouts.
    client.create_access_key(validated_name).await
}

async fn execute_outline_create_key_with(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineCreateKeyRequest,
) -> Result<OutlineCreateKeyResponse, OutlineRunnerError> {
    execute_outline_create_key_with_deadline(
        paths,
        service_state,
        req,
        OUTLINE_RUNNER_PRE_SEND_DEADLINE,
    )
    .await
}

async fn execute_outline_update_key_with_deadlines(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineUpdateKeyRequest,
    pre_send_deadline: Duration,
    readback_timeout: Duration,
) -> Result<OutlineKeyResponse, OutlineUpdateError> {
    let map_pre = |error| OutlineUpdateError {
        error,
        rename_applied: false,
    };
    validate_outline_key_id(&req.id).map_err(map_pre)?;
    let validated_name = match req.name {
        Some(raw) => Some(validate_outline_key_name(&raw).map_err(map_pre)?),
        None => None,
    };
    let validated_limit = match req.data_limit_bytes {
        Some(limit) => Some(validate_outline_data_limit(limit).map_err(map_pre)?),
        None => None,
    };
    if validated_name.is_none() && validated_limit.is_none() {
        return Err(map_pre(OutlineRunnerError::InvalidRequest(
            "Provide name and/or data_limit_bytes to update".into(),
        )));
    }

    let (_guard, client) =
        acquire_mutation_client(paths, service_state, pre_send_deadline, "update")
            .await
            .map_err(map_pre)?;

    let mut rename_applied = false;
    if let Some(ref name) = validated_name {
        client
            .rename_access_key(&req.id, name)
            .await
            .map_err(map_pre)?;
        rename_applied = true;
    }
    if let Some(limit) = validated_limit {
        let limit_res = match limit {
            Some(bytes) => client.set_access_key_data_limit(&req.id, bytes).await,
            None => client.delete_access_key_data_limit(&req.id).await,
        };
        if let Err(error) = limit_res {
            return Err(OutlineUpdateError {
                error,
                rename_applied,
            });
        }
    }

    // Post-update read-back and optional transfer metrics are best-effort: run concurrently under a
    // short cap and degrade to a partial key with OUTLINE_READBACK_FAILED rather than failing an
    // already-applied mutation.
    let metrics_cap = readback_timeout
        .saturating_sub(Duration::from_millis(20))
        .min(OUTLINE_UPDATE_METRICS_TIMEOUT);
    let readback = tokio::time::timeout(readback_timeout, async {
        let (raw_res, transfer_res) = tokio::join!(
            client.get_access_key_raw_with_fallback(&req.id),
            tokio::time::timeout(metrics_cap, client.get_transfer_metrics()),
        );
        let transfer_map = transfer_res.ok().flatten();
        raw_res.and_then(|raw| sanitize_access_key(&raw, transfer_map.as_ref()))
    })
    .await;

    match readback {
        Ok(Ok(key)) => Ok(OutlineKeyResponse {
            key: OutlineKeyResult::Full(key),
            partial: false,
            warning: None,
        }),
        Ok(Err(_)) => {
            tracing::warn!("outline post-update key readback failed after mutation succeeded");
            Ok(OutlineKeyResponse {
                key: OutlineKeyResult::Partial(partial_outline_key(
                    &req.id,
                    validated_name,
                    validated_limit,
                )),
                partial: true,
                warning: Some(OUTLINE_READBACK_FAILED.to_string()),
            })
        }
        Err(_) => {
            tracing::warn!("outline post-update key readback timed out after mutation succeeded");
            Ok(OutlineKeyResponse {
                key: OutlineKeyResult::Partial(partial_outline_key(
                    &req.id,
                    validated_name,
                    validated_limit,
                )),
                partial: true,
                warning: Some(OUTLINE_READBACK_FAILED.to_string()),
            })
        }
    }
}

async fn execute_outline_update_key_with(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineUpdateKeyRequest,
) -> Result<OutlineKeyResponse, OutlineUpdateError> {
    execute_outline_update_key_with_deadlines(
        paths,
        service_state,
        req,
        OUTLINE_RUNNER_PRE_SEND_DEADLINE,
        OUTLINE_READBACK_TIMEOUT,
    )
    .await
}

async fn execute_outline_delete_key_with_deadline(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineKeyIdRequest,
    pre_send_deadline: Duration,
) -> Result<OutlineMessageResponse, OutlineRunnerError> {
    validate_outline_key_id(&req.id)?;
    let (_guard, client) =
        acquire_mutation_client(paths, service_state, pre_send_deadline, "delete").await?;
    client.delete_access_key(&req.id).await?;
    Ok(OutlineMessageResponse {
        message: "Outline access key revoked".to_string(),
    })
}

async fn execute_outline_delete_key_with(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineKeyIdRequest,
) -> Result<OutlineMessageResponse, OutlineRunnerError> {
    execute_outline_delete_key_with_deadline(
        paths,
        service_state,
        req,
        OUTLINE_RUNNER_PRE_SEND_DEADLINE,
    )
    .await
}

async fn execute_outline_reveal_key_with_deadline(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineKeyIdRequest,
    deadline: Duration,
) -> Result<OutlineAccessUrlResponse, OutlineRunnerError> {
    validate_outline_key_id(&req.id)?;
    tokio::time::timeout(deadline, async {
        let client = load_configured_client(paths, service_state).await?;
        let raw = client.get_access_key_raw_with_fallback(&req.id).await?;
        let access_url = raw
            .get("accessUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                OutlineRunnerError::ApiError("Outline access key response missing accessUrl".into())
            })?;
        let access_url = validate_outline_access_url(access_url)?;
        Ok(OutlineAccessUrlResponse { access_url })
    })
    .await
    .map_err(|_| {
        tracing::warn!("outline runner reveal key operation timed out");
        OutlineRunnerError::Unavailable("Outline operation timed out".into())
    })?
}

async fn execute_outline_reveal_key_with(
    paths: &OutlinePaths,
    service_state: Option<&str>,
    req: OutlineKeyIdRequest,
) -> Result<OutlineAccessUrlResponse, OutlineRunnerError> {
    execute_outline_reveal_key_with_deadline(
        paths,
        service_state,
        req,
        OUTLINE_RUNNER_READ_DEADLINE,
    )
    .await
}

// ─────────────────────────────────────────────────────────────────────────────
// Runner Axum Handlers (`/v1/outline/...`)
// ─────────────────────────────────────────────────────────────────────────────

fn runner_ok<T: Serialize>(value: &T) -> (StatusCode, Json<RunnerResponse>) {
    match serde_json::to_string(value) {
        Ok(output) => (
            StatusCode::OK,
            Json(RunnerResponse {
                success: true,
                output,
                error: String::new(),
            }),
        ),
        Err(_) => runner_err(OutlineRunnerError::ApiError(
            "Failed to encode Outline response".into(),
        )),
    }
}

fn runner_err(err: OutlineRunnerError) -> (StatusCode, Json<RunnerResponse>) {
    (
        err.status_code(),
        Json(RunnerResponse {
            success: false,
            output: String::new(),
            error: err.encode_for_runner(),
        }),
    )
}

pub(crate) async fn handle_outline_status() -> (StatusCode, Json<RunnerResponse>) {
    match execute_outline_status_with_deadline(
        &OutlinePaths::system(),
        None,
        OUTLINE_RUNNER_READ_DEADLINE,
    )
    .await
    {
        Ok(status) => runner_ok(&status),
        Err(err) => runner_err(err),
    }
}

pub(crate) async fn handle_outline_list_keys() -> (StatusCode, Json<RunnerResponse>) {
    match execute_outline_list_keys_with(&OutlinePaths::system(), None).await {
        Ok(keys) => runner_ok(&keys),
        Err(err) => runner_err(err),
    }
}

pub(crate) async fn handle_outline_create_key(
    Json(req): Json<OutlineCreateKeyRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    match execute_outline_create_key_with(&OutlinePaths::system(), None, req).await {
        Ok(created) => runner_ok(&created),
        Err(err) => runner_err(err),
    }
}

pub(crate) async fn handle_outline_update_key(
    Json(req): Json<OutlineUpdateKeyRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    match execute_outline_update_key_with(&OutlinePaths::system(), None, req).await {
        Ok(updated) => runner_ok(&updated),
        Err(err) => (
            err.error.status_code(),
            Json(RunnerResponse {
                success: false,
                output: if err.rename_applied {
                    r#"{"rename_applied":true}"#.to_string()
                } else {
                    String::new()
                },
                error: err.error.encode_for_runner(),
            }),
        ),
    }
}

pub(crate) async fn handle_outline_delete_key(
    Json(req): Json<OutlineKeyIdRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    match execute_outline_delete_key_with(&OutlinePaths::system(), None, req).await {
        Ok(resp) => runner_ok(&resp),
        Err(err) => runner_err(err),
    }
}

pub(crate) async fn handle_outline_reveal_key(
    Json(req): Json<OutlineKeyIdRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    match execute_outline_reveal_key_with(&OutlinePaths::system(), None, req).await {
        Ok(resp) => runner_ok(&resp),
        Err(err) => runner_err(err),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Runner Client Dispatch Helpers (Called by `af-api`)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(unix)]
async fn post_outline_runner_raw<Req: Serialize + ?Sized>(
    endpoint: &str,
    payload: &Req,
    timeout: Duration,
) -> Result<RunnerResponse, OutlineRunnerError> {
    let sock_path = resolve_runner_socket_path();
    let body_bytes = serde_json::to_vec(payload).map_err(|_| {
        OutlineRunnerError::InvalidRequest("Failed to serialize Outline request".into())
    })?;
    let endpoint_owned = endpoint.to_string();

    let fut = async move {
        let stream = tokio::net::UnixStream::connect(&sock_path)
            .await
            .map_err(|_| {
                OutlineRunnerError::Unavailable(
                    "Privileged runner is unavailable; check aetherflow-runner".into(),
                )
            })?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
            .await
            .map_err(|_| {
                OutlineRunnerError::Unavailable(
                    "Privileged runner is unavailable; check aetherflow-runner".into(),
                )
            })?;
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = hyper::Request::builder()
            .method(hyper::Method::POST)
            .uri(&endpoint_owned)
            .header("Host", "unix")
            .header("Content-Type", "application/json");
        if let Some(request_id) = current_runner_request_id() {
            builder = builder.header(RUNNER_REQUEST_ID_HEADER, request_id);
        }
        let req = builder
            .body(Full::new(Bytes::from(body_bytes)))
            .map_err(|_| {
                OutlineRunnerError::InvalidRequest("Failed to build Outline HTTP request".into())
            })?;

        let resp = sender.send_request(req).await.map_err(|_| {
            OutlineRunnerError::Unavailable(
                "Privileged runner is unavailable; check aetherflow-runner".into(),
            )
        })?;
        let status = resp.status();
        let collected = Limited::new(resp.into_body(), OUTLINE_MAX_RESPONSE_BYTES)
            .collect()
            .await
            .map_err(|_| {
                OutlineRunnerError::ApiError("Runner returned an invalid Outline response".into())
            })?
            .to_bytes();

        match serde_json::from_slice::<RunnerResponse>(&collected) {
            Ok(decoded) => Ok(decoded),
            // An older runner that lacks the `/v1/outline/*` routes answers HTTP 404 with
            // an empty/non-JSON body. Distinguish that from a typed `RunnerResponse` error.
            Err(_) if status == StatusCode::NOT_FOUND => Err(OutlineRunnerError::NotSupported),
            Err(_) => Err(OutlineRunnerError::ApiError(
                "Runner returned an invalid Outline response".into(),
            )),
        }
    };

    tokio::time::timeout(timeout, fut).await.map_err(|_| {
        tracing::warn!("outline runner dispatch request timed out");
        OutlineRunnerError::Unavailable("Outline operation timed out".into())
    })?
}

#[cfg(not(unix))]
async fn post_outline_runner_raw<Req: Serialize + ?Sized>(
    _endpoint: &str,
    _payload: &Req,
    _timeout: Duration,
) -> Result<RunnerResponse, OutlineRunnerError> {
    Err(OutlineRunnerError::Unavailable(
        "Privileged runner is unavailable; check aetherflow-runner".into(),
    ))
}

async fn dispatch_outline_json<Req: Serialize + ?Sized, Resp: serde::de::DeserializeOwned>(
    endpoint: &str,
    payload: &Req,
    timeout: Duration,
) -> Result<Resp, OutlineRunnerError> {
    let result = post_outline_runner_raw(endpoint, payload, timeout).await?;
    if !result.success {
        return Err(OutlineRunnerError::decode_from_runner(&result.error));
    }
    serde_json::from_str(&result.output).map_err(|_| {
        OutlineRunnerError::ApiError("Runner returned an invalid Outline response".into())
    })
}

pub async fn dispatch_outline_status() -> Result<OutlineStatusResponse, OutlineRunnerError> {
    dispatch_outline_json("/v1/outline/status", &(), OUTLINE_DISPATCH_READ_TIMEOUT).await
}

pub async fn dispatch_outline_list_keys() -> Result<OutlineKeysResponse, OutlineRunnerError> {
    dispatch_outline_json("/v1/outline/keys/list", &(), OUTLINE_DISPATCH_READ_TIMEOUT).await
}

pub async fn dispatch_outline_create_key(
    req: &OutlineCreateKeyRequest,
) -> Result<OutlineCreateKeyResponse, OutlineRunnerError> {
    dispatch_outline_json(
        "/v1/outline/keys/create",
        req,
        OUTLINE_DISPATCH_MUTATION_TIMEOUT,
    )
    .await
}

pub async fn dispatch_outline_update_key(
    req: &OutlineUpdateKeyRequest,
) -> Result<OutlineKeyResponse, OutlineUpdateError> {
    let result = post_outline_runner_raw(
        "/v1/outline/keys/update",
        req,
        OUTLINE_DISPATCH_MUTATION_TIMEOUT,
    )
    .await
    .map_err(|error| OutlineUpdateError {
        error,
        rename_applied: false,
    })?;
    if !result.success {
        let rename_applied = serde_json::from_str::<Value>(&result.output)
            .ok()
            .and_then(|v| v.get("rename_applied").and_then(Value::as_bool))
            .unwrap_or(false);
        return Err(OutlineUpdateError {
            error: OutlineRunnerError::decode_from_runner(&result.error),
            rename_applied,
        });
    }
    serde_json::from_str(&result.output).map_err(|_| OutlineUpdateError {
        error: OutlineRunnerError::ApiError("Runner returned an invalid Outline response".into()),
        rename_applied: false,
    })
}

pub async fn dispatch_outline_delete_key(
    id: &str,
) -> Result<OutlineMessageResponse, OutlineRunnerError> {
    dispatch_outline_json(
        "/v1/outline/keys/delete",
        &OutlineKeyIdRequest { id: id.to_string() },
        OUTLINE_DISPATCH_MUTATION_TIMEOUT,
    )
    .await
}

pub async fn dispatch_outline_reveal_key(
    id: &str,
) -> Result<OutlineAccessUrlResponse, OutlineRunnerError> {
    dispatch_outline_json(
        "/v1/outline/keys/reveal",
        &OutlineKeyIdRequest { id: id.to_string() },
        OUTLINE_DISPATCH_READ_TIMEOUT,
    )
    .await
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::PrivateKeyDer;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::TlsAcceptor;

    fn generate_self_signed_cert(
        dir: &Path,
    ) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>, String) {
        let cert_path = dir.join("cert.pem");
        let key_path = dir.join("key.pem");
        let out = std::process::Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=127.0.0.1",
                "-keyout",
            ])
            .arg(&key_path)
            .arg("-out")
            .arg(&cert_path)
            .output()
            .expect("openssl must be installed for TLS tests");
        assert!(
            out.status.success(),
            "openssl failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&cert_path)
            .unwrap()
            .map(|c| c.unwrap())
            .collect();
        let key = PrivateKeyDer::from_pem_file(&key_path).unwrap();
        let sha256_hex = hex::encode_upper(Sha256::digest(certs[0].as_ref()));
        (certs, key, sha256_hex)
    }

    struct MockShadowboxState {
        prefix: String,
        received_http_requests: AtomicUsize,
        fail_metrics: AtomicBool,
        legacy_no_single_key_get: AtomicBool,
        fail_rename: AtomicBool,
        fail_limit: AtomicBool,
        fail_readback: AtomicBool,
        readback_delay_ms: AtomicU64,
        keys: std::sync::Mutex<Vec<Value>>,
    }

    async fn spawn_mock_shadowbox(
        certs: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        state: Arc<MockShadowboxState>,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let handle = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let state = state.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = tls.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    state.received_http_requests.fetch_add(1, Ordering::SeqCst);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let body_str = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                    let Some(rel) = path.strip_prefix(&format!("{}/", state.prefix)) else {
                        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = tls.write_all(resp.as_bytes()).await;
                        return;
                    };

                    let (status_line, resp_body) = match (method, rel) {
                        ("GET", "server") => (
                            "200 OK",
                            json!({
                                "name": "Outline Home",
                                "serverId": "srv-123",
                                "metricsEnabled": true,
                                "createdTimestampMs": 1_700_000_000_000u64,
                                "version": "1.12.3",
                                "portForNewAccessKeys": 28442,
                                "hostnameForAccessKeys": "vpn.example.com",
                                "accessKeyDataLimit": { "bytes": 50_000_000_000u64 }
                            })
                            .to_string(),
                        ),
                        ("GET", "metrics/transfer") => {
                            if state.fail_metrics.load(Ordering::SeqCst) {
                                (
                                    "500 Internal Server Error",
                                    "{\"code\":\"ERR\"}".to_string(),
                                )
                            } else {
                                (
                                    "200 OK",
                                    json!({
                                        "bytesTransferredByUserId": {
                                            "0": 1_048_576u64,
                                            "1": 2_097_152u64
                                        }
                                    })
                                    .to_string(),
                                )
                            }
                        }
                        ("GET", "access-keys") => {
                            if state.fail_readback.load(Ordering::SeqCst) {
                                (
                                    "500 Internal Server Error",
                                    "{\"code\":\"ERR\"}".to_string(),
                                )
                            } else {
                                let keys = state.keys.lock().unwrap().clone();
                                ("200 OK", json!({ "accessKeys": keys }).to_string())
                            }
                        }
                        ("POST", "access-keys") => {
                            let mut keys = state.keys.lock().unwrap();
                            let next_id = keys.len().to_string();
                            let created = json!({
                                "id": next_id,
                                "name": "",
                                "password": "super-secret-password",
                                "port": 28442,
                                "method": "chacha20-ietf-poly1305",
                                "accessUrl": format!("ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1#key-{next_id}")
                            });
                            keys.push(created.clone());
                            ("201 Created", created.to_string())
                        }
                        ("GET", r) if r.starts_with("access-keys/") => {
                            let delay = state.readback_delay_ms.load(Ordering::SeqCst);
                            if delay > 0 {
                                tokio::time::sleep(Duration::from_millis(delay)).await;
                            }
                            if state.fail_readback.load(Ordering::SeqCst) {
                                (
                                    "500 Internal Server Error",
                                    "{\"code\":\"ERR\"}".to_string(),
                                )
                            } else if state.legacy_no_single_key_get.load(Ordering::SeqCst) {
                                ("404 Not Found", String::new())
                            } else {
                                let id = &r["access-keys/".len()..];
                                let keys = state.keys.lock().unwrap();
                                match keys.iter().find(|k| k["id"].as_str() == Some(id)) {
                                    Some(k) => ("200 OK", k.to_string()),
                                    None => ("404 Not Found", String::new()),
                                }
                            }
                        }
                        ("PUT", r) if r.starts_with("access-keys/") && r.ends_with("/name") => {
                            if state.fail_rename.load(Ordering::SeqCst) {
                                (
                                    "500 Internal Server Error",
                                    "{\"code\":\"ERR\"}".to_string(),
                                )
                            } else {
                                let id = &r["access-keys/".len()..r.len() - "/name".len()];
                                let parsed: Value =
                                    serde_json::from_str(body_str).unwrap_or_default();
                                let new_name = parsed["name"].as_str().unwrap_or("").to_string();
                                let mut keys = state.keys.lock().unwrap();
                                if let Some(k) =
                                    keys.iter_mut().find(|k| k["id"].as_str() == Some(id))
                                {
                                    k["name"] = json!(new_name);
                                    ("204 No Content", String::new())
                                } else {
                                    ("404 Not Found", String::new())
                                }
                            }
                        }
                        ("PUT", r)
                            if r.starts_with("access-keys/") && r.ends_with("/data-limit") =>
                        {
                            if state.fail_limit.load(Ordering::SeqCst) {
                                (
                                    "500 Internal Server Error",
                                    "{\"code\":\"ERR\"}".to_string(),
                                )
                            } else {
                                let id = &r["access-keys/".len()..r.len() - "/data-limit".len()];
                                let parsed: Value =
                                    serde_json::from_str(body_str).unwrap_or_default();
                                let limit = parsed["limit"]["bytes"].as_u64().unwrap_or(0);
                                let mut keys = state.keys.lock().unwrap();
                                if let Some(k) =
                                    keys.iter_mut().find(|k| k["id"].as_str() == Some(id))
                                {
                                    k["dataLimit"] = json!({ "bytes": limit });
                                    ("204 No Content", String::new())
                                } else {
                                    ("404 Not Found", String::new())
                                }
                            }
                        }
                        ("DELETE", r)
                            if r.starts_with("access-keys/") && r.ends_with("/data-limit") =>
                        {
                            let id = &r["access-keys/".len()..r.len() - "/data-limit".len()];
                            let mut keys = state.keys.lock().unwrap();
                            if let Some(k) = keys.iter_mut().find(|k| k["id"].as_str() == Some(id))
                            {
                                if let Some(obj) = k.as_object_mut() {
                                    obj.remove("dataLimit");
                                }
                                ("204 No Content", String::new())
                            } else {
                                ("404 Not Found", String::new())
                            }
                        }
                        ("DELETE", r) if r.starts_with("access-keys/") => {
                            let id = &r["access-keys/".len()..];
                            let mut keys = state.keys.lock().unwrap();
                            let before = keys.len();
                            keys.retain(|k| k["id"].as_str() != Some(id));
                            if keys.len() < before {
                                ("204 No Content", String::new())
                            } else {
                                ("404 Not Found", String::new())
                            }
                        }
                        _ => ("404 Not Found", String::new()),
                    };

                    let header = format!(
                        "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_body.len()
                    );
                    let _ = tls.write_all(header.as_bytes()).await;
                    if !resp_body.is_empty() {
                        let _ = tls.write_all(resp_body.as_bytes()).await;
                    }
                    let _ = tls.shutdown().await;
                });
            }
        });

        (port, handle)
    }

    fn make_paths(dir: &Path, installed: bool, config_json: Option<&str>) -> OutlinePaths {
        let unit_path = dir.join("af-outlinevpn.service");
        let runtime_path = dir.join("main.js");
        let manager_config_path = dir.join("manager-config.json");
        if installed {
            fs::write(&unit_path, "[Unit]\n").unwrap();
        }
        if let Some(raw) = config_json {
            fs::write(&manager_config_path, raw).unwrap();
        }
        OutlinePaths {
            unit_path,
            runtime_path,
            manager_config_path,
        }
    }

    #[test]
    fn validates_key_id_name_limit_and_access_url() {
        for ok_id in ["0", "1", "key_abc-123", &"a".repeat(64)] {
            assert!(validate_outline_key_id(ok_id).is_ok(), "{ok_id}");
        }
        for bad_id in ["", ".", "..", "a/b", "a b", "key?x=1", &"a".repeat(65)] {
            assert_eq!(
                validate_outline_key_id(bad_id).unwrap_err().code(),
                INVALID_OUTLINE_REQUEST,
                "{bad_id}"
            );
        }

        assert_eq!(validate_outline_key_name("  Laptop  ").unwrap(), "Laptop");
        assert_eq!(validate_outline_key_name("").unwrap(), "");
        assert_eq!(
            validate_outline_key_name(&"x".repeat(100)).unwrap().len(),
            100
        );
        assert_eq!(
            validate_outline_key_name(&"x".repeat(101))
                .unwrap_err()
                .code(),
            INVALID_OUTLINE_REQUEST
        );
        for ctrl in ["bad\nname", "bad\rname", "bad\0name", "bad\tname"] {
            assert_eq!(
                validate_outline_key_name(ctrl).unwrap_err().code(),
                INVALID_OUTLINE_REQUEST,
                "{ctrl:?}"
            );
        }

        assert_eq!(validate_outline_data_limit(None).unwrap(), None);
        assert_eq!(validate_outline_data_limit(Some(0)).unwrap(), Some(0));
        assert_eq!(
            validate_outline_data_limit(Some(OUTLINE_MAX_LIMIT_BYTES)).unwrap(),
            Some(OUTLINE_MAX_LIMIT_BYTES)
        );
        assert_eq!(
            validate_outline_data_limit(Some(OUTLINE_MAX_LIMIT_BYTES + 1))
                .unwrap_err()
                .code(),
            INVALID_OUTLINE_REQUEST
        );

        assert!(validate_outline_access_url("ss://YWVzOjEyMw@host:28442/?outline=1").is_ok());
        for bad_url in [
            "",
            "ss://",
            "http://evil.example/ss",
            "https://evil.example",
            "ss://abc\nnewline",
            &format!("ss://{}", "a".repeat(2050)),
        ] {
            let err = validate_outline_access_url(bad_url).unwrap_err();
            assert_eq!(err.code(), OUTLINE_API_ERROR, "{bad_url}");
            assert!(!err.to_string().contains("evil.example"));
            assert!(!err.to_string().contains("ss://"));
        }
    }

    #[test]
    fn update_request_distinguishes_absent_null_and_value_for_data_limit() {
        let absent: OutlineUpdateKeyRequest =
            serde_json::from_str(r#"{"id":"1","name":"Phone"}"#).unwrap();
        assert_eq!(absent.data_limit_bytes, None);
        assert_eq!(absent.name.as_deref(), Some("Phone"));

        let removed: OutlineUpdateKeyRequest =
            serde_json::from_str(r#"{"id":"1","data_limit_bytes":null}"#).unwrap();
        assert_eq!(removed.data_limit_bytes, Some(None));
        assert_eq!(removed.name, None);

        let set: OutlineUpdateKeyRequest =
            serde_json::from_str(r#"{"id":"1","data_limit_bytes":1000}"#).unwrap();
        assert_eq!(set.data_limit_bytes, Some(Some(1000)));
    }

    #[tokio::test]
    async fn status_handles_not_installed_unconfigured_and_inactive_shapes() {
        let dir = env::temp_dir().join(format!("af-outline-shapes-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        // Not installed (even if a stale manager-config.json remained after uninstall)
        let not_installed_paths = make_paths(
            &dir,
            false,
            Some(
                r#"{"apiUrl":"https://203.0.113.7:28441/SecretPrefix123456","certSha256":"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF"}"#,
            ),
        );
        let st = execute_outline_status_with(&not_installed_paths, Some("inactive")).await;
        assert!(!st.installed);
        assert_eq!(st.service_state, "not_installed");
        assert!(!st.configured);
        assert!(st.server.is_none());
        assert!(st.key_count.is_none());
        assert!(st.transfer_30d_bytes.is_none());
        assert!(st.error.is_none());
        assert_eq!(
            execute_outline_list_keys_with(&not_installed_paths, Some("inactive"))
                .await
                .unwrap_err(),
            OutlineRunnerError::NotInstalled
        );

        // Installed, unconfigured (no manager-config.json)
        let dir_unconf = dir.join("unconf");
        fs::create_dir_all(&dir_unconf).unwrap();
        let unconf_paths = make_paths(&dir_unconf, true, None);
        let st = execute_outline_status_with(&unconf_paths, Some("inactive")).await;
        assert!(st.installed);
        assert_eq!(st.service_state, "inactive");
        assert!(!st.configured);
        assert!(st.server.is_none());
        assert!(st.error.is_none());
        assert_eq!(
            execute_outline_list_keys_with(&unconf_paths, Some("active"))
                .await
                .unwrap_err()
                .code(),
            OUTLINE_NOT_CONFIGURED
        );

        // Installed, configured, inactive
        let dir_inactive = dir.join("inactive");
        fs::create_dir_all(&dir_inactive).unwrap();
        let inactive_paths = make_paths(
            &dir_inactive,
            true,
            Some(
                r#"{"apiUrl":"https://203.0.113.7:28441/SecretPrefix123456","certSha256":"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF"}"#,
            ),
        );
        let st = execute_outline_status_with(&inactive_paths, Some("inactive")).await;
        assert!(st.installed);
        assert_eq!(st.service_state, "inactive");
        assert!(st.configured);
        assert!(st.server.is_none());
        assert!(st.key_count.is_none());
        assert!(st.error.is_none());
        assert_eq!(
            execute_outline_list_keys_with(&inactive_paths, Some("inactive"))
                .await
                .unwrap_err()
                .code(),
            OUTLINE_UNAVAILABLE
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tls_fingerprint_pin_accepts_matching_cert_and_rejects_mismatch_before_sending_secret()
    {
        let dir = env::temp_dir().join(format!("af-outline-tls-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let (certs, key, cert_sha256) = generate_self_signed_cert(&dir);
        let prefix = "/SecretManagementPrefix12345678".to_string();
        let state = Arc::new(MockShadowboxState {
            prefix: prefix.clone(),
            received_http_requests: AtomicUsize::new(0),
            fail_metrics: AtomicBool::new(false),
            legacy_no_single_key_get: AtomicBool::new(false),
            fail_rename: AtomicBool::new(false),
            fail_limit: AtomicBool::new(false),
            fail_readback: AtomicBool::new(false),
            readback_delay_ms: AtomicU64::new(0),
            keys: std::sync::Mutex::new(vec![json!({
                "id": "0",
                "name": "Admin Laptop",
                "password": "leaked-if-unsanitized",
                "port": 28442,
                "method": "chacha20-ietf-poly1305",
                "accessUrl": "ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1#key-0",
                "dataLimit": { "bytes": 10_000_000_000u64 }
            })]),
        });
        let (port, server_handle) = spawn_mock_shadowbox(certs, key, state.clone()).await;

        // 1. Mismatched SHA-256 MUST fail TLS handshake before any HTTP bytes reach the server.
        let wrong_sha256 = "F".repeat(64);
        assert_ne!(wrong_sha256, cert_sha256);
        let bad_dir = dir.join("bad-pin");
        fs::create_dir_all(&bad_dir).unwrap();
        let bad_paths = make_paths(
            &bad_dir,
            true,
            Some(&format!(
                r#"{{"apiUrl":"https://vpn.example.com:{port}{prefix}","certSha256":"{wrong_sha256}"}}"#
            )),
        );
        let err = execute_outline_list_keys_with(&bad_paths, Some("active"))
            .await
            .unwrap_err();
        assert_eq!(err.code(), OUTLINE_UNAVAILABLE);
        assert!(
            err.to_string().contains("certificate fingerprint mismatch"),
            "expected fingerprint mismatch message, got: {err}"
        );
        assert!(
            !err.to_string().contains(&prefix),
            "error leaked management secret: {err}"
        );
        assert_eq!(
            state.received_http_requests.load(Ordering::SeqCst),
            0,
            "server must receive ZERO HTTP requests when cert fingerprint does not match"
        );

        // 2. Matching SHA-256 succeeds; list response MUST NOT contain password or accessUrl.
        let good_dir = dir.join("good-pin");
        fs::create_dir_all(&good_dir).unwrap();
        let good_paths = make_paths(
            &good_dir,
            true,
            Some(&format!(
                r#"{{"apiUrl":"https://vpn.example.com:{port}{prefix}","certSha256":"{cert_sha256}"}}"#
            )),
        );
        let status = execute_outline_status_with(&good_paths, Some("active")).await;
        assert!(status.installed && status.configured && status.error.is_none());
        assert_eq!(status.key_count, Some(1));
        assert_eq!(status.transfer_30d_bytes, Some(3_145_728));
        let srv = status.server.unwrap();
        assert_eq!(srv.name, "Outline Home");
        assert_eq!(srv.version, "1.12.3");
        assert_eq!(srv.port_for_new_access_keys, 28442);
        assert_eq!(srv.access_key_data_limit_bytes, Some(50_000_000_000));
        assert!(srv.created_at.starts_with("2023-11-14T"));

        let listed = execute_outline_list_keys_with(&good_paths, Some("active"))
            .await
            .unwrap();
        let serialized_list = serde_json::to_string(&listed).unwrap();
        assert!(!serialized_list.contains("leaked-if-unsanitized"));
        assert!(!serialized_list.contains("ss://"));
        assert!(!serialized_list.contains("password"));
        assert!(!serialized_list.contains("accessUrl"));
        assert_eq!(listed.keys.len(), 1);
        assert_eq!(listed.keys[0].id, "0");
        assert_eq!(listed.keys[0].transfer_30d_bytes, Some(1_048_576));
        assert_eq!(listed.keys[0].data_limit_bytes, Some(10_000_000_000));

        // 3. Create key with name returns access_url once and strips password.
        let created = execute_outline_create_key_with(
            &good_paths,
            Some("active"),
            OutlineCreateKeyRequest {
                name: Some("  Phone  ".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(created.key.name, "Phone");
        assert!(created.access_url.starts_with("ss://"));
        let created_json = serde_json::to_string(&created).unwrap();
        assert!(!created_json.contains("super-secret-password"));

        // 4. Update key name & data limit, then remove limit.
        let updated = execute_outline_update_key_with(
            &good_paths,
            Some("active"),
            OutlineUpdateKeyRequest {
                id: created.key.id.clone(),
                name: Some("Work Phone".into()),
                data_limit_bytes: Some(Some(5_000_000_000)),
            },
        )
        .await
        .unwrap();
        assert!(!updated.partial);
        assert!(updated.warning.is_none());
        let OutlineKeyResult::Full(ref full_updated) = updated.key else {
            panic!("expected full key on successful read-back");
        };
        assert_eq!(full_updated.name, "Work Phone");
        assert_eq!(full_updated.data_limit_bytes, Some(5_000_000_000));
        let updated_json = serde_json::to_string(&updated).unwrap();
        assert!(!updated_json.contains("ss://"));
        assert!(!updated_json.contains("super-secret-password"));
        assert!(!updated_json.contains("\"partial\""));

        let unlimited = execute_outline_update_key_with(
            &good_paths,
            Some("active"),
            OutlineUpdateKeyRequest {
                id: created.key.id.clone(),
                name: None,
                data_limit_bytes: Some(None),
            },
        )
        .await
        .unwrap();
        let OutlineKeyResult::Full(ref full_unlimited) = unlimited.key else {
            panic!("expected full key on limit removal");
        };
        assert_eq!(full_unlimited.data_limit_bytes, None);

        // 5. Metrics failure tolerance: transfer fields become None, everything else succeeds.
        state.fail_metrics.store(true, Ordering::SeqCst);
        let status_no_metrics = execute_outline_status_with(&good_paths, Some("active")).await;
        assert!(status_no_metrics.server.is_some());
        assert!(status_no_metrics.error.is_none());
        assert_eq!(status_no_metrics.transfer_30d_bytes, None);
        let list_no_metrics = execute_outline_list_keys_with(&good_paths, Some("active"))
            .await
            .unwrap();
        assert!(list_no_metrics
            .keys
            .iter()
            .all(|k| k.transfer_30d_bytes.is_none()));

        // 6. Fallback for reveal on older Shadowbox servers without GET /access-keys/{id}.
        state.legacy_no_single_key_get.store(true, Ordering::SeqCst);
        let revealed = execute_outline_reveal_key_with(
            &good_paths,
            Some("active"),
            OutlineKeyIdRequest {
                id: created.key.id.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(revealed.access_url, created.access_url);
        assert_eq!(
            execute_outline_reveal_key_with(
                &good_paths,
                Some("active"),
                OutlineKeyIdRequest {
                    id: "missing-id".into(),
                },
            )
            .await
            .unwrap_err(),
            OutlineRunnerError::KeyNotFound
        );

        // 7. Delete key succeeds and subsequent delete returns KeyNotFound.
        let deleted = execute_outline_delete_key_with(
            &good_paths,
            Some("active"),
            OutlineKeyIdRequest {
                id: created.key.id.clone(),
            },
        )
        .await
        .unwrap();
        assert!(!deleted.message.is_empty());
        assert_eq!(
            execute_outline_delete_key_with(
                &good_paths,
                Some("active"),
                OutlineKeyIdRequest { id: created.key.id },
            )
            .await
            .unwrap_err(),
            OutlineRunnerError::KeyNotFound
        );

        server_handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn debug_redacts_access_url_and_timeout_budgets_align() {
        let create_resp = OutlineCreateKeyResponse {
            key: OutlineAccessKey {
                id: "1".into(),
                name: "Laptop".into(),
                port: 28442,
                method: "chacha20-ietf-poly1305".into(),
                data_limit_bytes: None,
                transfer_30d_bytes: None,
            },
            access_url: "ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1".into(),
            warning: Some(OUTLINE_RENAME_FAILED.into()),
        };
        let create_dbg = format!("{create_resp:?}");
        assert!(create_dbg.contains("<redacted>"), "{create_dbg}");
        assert!(!create_dbg.contains("ss://"), "{create_dbg}");
        assert!(!create_dbg.contains("YWVzOjEyMw"), "{create_dbg}");

        let reveal_resp = OutlineAccessUrlResponse {
            access_url: "ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1".into(),
        };
        let reveal_dbg = format!("{reveal_resp:?}");
        assert!(reveal_dbg.contains("<redacted>"), "{reveal_dbg}");
        assert!(!reveal_dbg.contains("ss://"), "{reveal_dbg}");

        assert!(OUTLINE_DISPATCH_READ_TIMEOUT > OUTLINE_RUNNER_READ_DEADLINE);
        assert_eq!(
            OUTLINE_RUNNER_MUTATION_WORST_CASE,
            OUTLINE_RUNNER_PRE_SEND_DEADLINE + OUTLINE_HTTP_TIMEOUT * 2 + OUTLINE_READBACK_TIMEOUT
        );
        assert!(OUTLINE_DISPATCH_MUTATION_TIMEOUT > OUTLINE_RUNNER_MUTATION_WORST_CASE);
    }

    #[test]
    fn partial_key_response_serializes_only_changed_fields_and_round_trips() {
        // Rename only: omits data_limit_bytes, port, method, transfer_30d_bytes.
        let rename_only = OutlineKeyResponse {
            key: OutlineKeyResult::Partial(partial_outline_key("7", Some("Renamed".into()), None)),
            partial: true,
            warning: Some(OUTLINE_READBACK_FAILED.into()),
        };
        let v = serde_json::to_value(&rename_only).unwrap();
        assert_eq!(v["partial"], json!(true));
        assert_eq!(v["warning"], json!(OUTLINE_READBACK_FAILED));
        assert_eq!(v["key"], json!({ "id": "7", "name": "Renamed" }));
        let decoded: OutlineKeyResponse = serde_json::from_value(v).unwrap();
        assert_eq!(decoded, rename_only);

        // Limit removed only: emits explicit data_limit_bytes: null, omits name/port/method.
        let limit_removed = OutlineKeyResponse {
            key: OutlineKeyResult::Partial(partial_outline_key("7", None, Some(None))),
            partial: true,
            warning: Some(OUTLINE_READBACK_FAILED.into()),
        };
        let v = serde_json::to_value(&limit_removed).unwrap();
        assert_eq!(v["key"], json!({ "id": "7", "data_limit_bytes": null }));
        let decoded: OutlineKeyResponse = serde_json::from_value(v).unwrap();
        assert_eq!(decoded, limit_removed);

        // Limit set only: emits id + data_limit_bytes only.
        let limit_set = OutlineKeyResponse {
            key: OutlineKeyResult::Partial(partial_outline_key(
                "7",
                None,
                Some(Some(5_000_000_000)),
            )),
            partial: true,
            warning: Some(OUTLINE_READBACK_FAILED.into()),
        };
        let v = serde_json::to_value(&limit_set).unwrap();
        assert_eq!(
            v["key"],
            json!({ "id": "7", "data_limit_bytes": 5_000_000_000u64 })
        );
        let decoded: OutlineKeyResponse = serde_json::from_value(v).unwrap();
        assert_eq!(decoded, limit_set);
    }

    #[derive(Debug)]
    struct FixedCertResolver(Arc<rustls::sign::CertifiedKey>);

    impl rustls::server::ResolvesServerCert for FixedCertResolver {
        fn resolve(
            &self,
            _client_hello: rustls::server::ClientHello<'_>,
        ) -> Option<Arc<rustls::sign::CertifiedKey>> {
            Some(self.0.clone())
        }
    }

    #[tokio::test]
    async fn pinned_cert_with_mismatched_signing_key_is_rejected_as_tls_handshake_failure() {
        let dir = env::temp_dir().join(format!("af-outline-badkey-{}", uuid::Uuid::new_v4()));
        let dir_a = dir.join("cert-a");
        let dir_b = dir.join("cert-b");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        let (certs_a, _key_a, sha256_a) = generate_self_signed_cert(&dir_a);
        let (_certs_b, key_b, sha256_b) = generate_self_signed_cert(&dir_b);
        assert_ne!(sha256_a, sha256_b);

        // Verify the custom verifier reports ApplicationVerificationFailure on a cert mismatch.
        let mut expected_bytes = [0u8; 32];
        expected_bytes.copy_from_slice(&hex::decode(&sha256_a).unwrap());
        let verifier = PinnedSha256Verifier::new(expected_bytes);
        let server_name = ServerName::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST).into());
        let mismatch_err = verifier
            .verify_server_cert(&_certs_b[0], &[], &server_name, &[], UnixTime::now())
            .unwrap_err();
        assert!(
            matches!(
                mismatch_err,
                rustls::Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure
                )
            ),
            "expected ApplicationVerificationFailure, got {mismatch_err:?}"
        );

        // Serve pinned cert A while signing the TLS handshake with unrelated private key B.
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let signing_key_b = provider.key_provider.load_private_key(key_b).unwrap();
        let forged = Arc::new(rustls::sign::CertifiedKey::new(certs_a, signing_key_b));
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(FixedCertResolver(forged)));
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received_requests = Arc::new(AtomicUsize::new(0));
        let received_srv = received_requests.clone();
        let server_handle = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let received_srv = received_srv.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut buf = [0u8; 1024];
                    if let Ok(n) = tls.read(&mut buf).await {
                        if n > 0 {
                            received_srv.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                });
            }
        });

        let prefix = "/SecretManagementPrefix12345678";
        let paths = make_paths(
            &dir,
            true,
            Some(&format!(
                r#"{{"apiUrl":"https://vpn.example.com:{port}{prefix}","certSha256":"{sha256_a}"}}"#
            )),
        );
        let err = execute_outline_list_keys_with(&paths, Some("active"))
            .await
            .unwrap_err();
        assert_eq!(err.code(), OUTLINE_UNAVAILABLE);
        assert!(
            err.to_string().contains("TLS handshake failed"),
            "expected generic TLS handshake error (not pin mismatch), got: {err}"
        );
        assert!(
            !err.to_string().contains("fingerprint mismatch"),
            "must not misclassify handshake signature failure as pin mismatch: {err}"
        );
        assert_eq!(
            received_requests.load(Ordering::SeqCst),
            0,
            "impersonating server must receive zero HTTP bytes"
        );

        server_handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn create_rename_failure_update_readback_failure_and_invalid_list_ids() {
        let dir = env::temp_dir().join(format!("af-outline-warn-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let (certs, key, cert_sha256) = generate_self_signed_cert(&dir);
        let prefix = "/SecretManagementPrefix12345678".to_string();
        let state = Arc::new(MockShadowboxState {
            prefix: prefix.clone(),
            received_http_requests: AtomicUsize::new(0),
            fail_metrics: AtomicBool::new(false),
            legacy_no_single_key_get: AtomicBool::new(false),
            fail_rename: AtomicBool::new(true),
            fail_limit: AtomicBool::new(false),
            fail_readback: AtomicBool::new(false),
            readback_delay_ms: AtomicU64::new(0),
            keys: std::sync::Mutex::new(vec![
                json!({
                    "id": "0",
                    "name": "Valid Key",
                    "password": "secret",
                    "port": 28442,
                    "method": "chacha20-ietf-poly1305",
                    "accessUrl": "ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1#key-0"
                }),
                json!({
                    "id": "../bad-id",
                    "name": "Bad Key",
                    "password": "secret",
                    "port": 28442,
                    "method": "chacha20-ietf-poly1305",
                    "accessUrl": "ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1#bad"
                }),
                json!({
                    "id": "",
                    "name": "Empty ID Key",
                    "port": 28442,
                    "method": "chacha20-ietf-poly1305"
                }),
                json!({
                    "id": null,
                    "name": "Null ID Key",
                    "port": 28442,
                    "method": "chacha20-ietf-poly1305"
                }),
                json!({
                    "name": "Missing ID Key",
                    "port": 28442,
                    "method": "chacha20-ietf-poly1305"
                }),
            ]),
        });
        let (port, server_handle) = spawn_mock_shadowbox(certs, key, state.clone()).await;
        let paths = make_paths(
            &dir,
            true,
            Some(&format!(
                r#"{{"apiUrl":"https://vpn.example.com:{port}{prefix}","certSha256":"{cert_sha256}"}}"#
            )),
        );

        // 1. Key list skips entries with invalid, empty, null, or missing IDs, matching status key_count.
        let status = execute_outline_status_with(&paths, Some("active")).await;
        assert_eq!(status.key_count, Some(1));
        let listed = execute_outline_list_keys_with(&paths, Some("active"))
            .await
            .unwrap();
        assert_eq!(listed.keys.len(), 1);
        assert_eq!(listed.keys[0].id, "0");

        // 2. Create with follow-up rename failure still returns key + access_url + OUTLINE_RENAME_FAILED warning.
        let created = execute_outline_create_key_with(
            &paths,
            Some("active"),
            OutlineCreateKeyRequest {
                name: Some("Wanted Name".into()),
            },
        )
        .await
        .unwrap();
        assert!(created.access_url.starts_with("ss://"));
        assert_eq!(created.key.name, "");
        assert_eq!(created.warning.as_deref(), Some(OUTLINE_RENAME_FAILED));

        // 3. Update succeeds on Shadowbox even if post-update readback fails; returns partial key with ONLY changed fields.
        state.fail_rename.store(false, Ordering::SeqCst);
        state.fail_readback.store(true, Ordering::SeqCst);
        let updated = execute_outline_update_key_with(
            &paths,
            Some("active"),
            OutlineUpdateKeyRequest {
                id: "0".into(),
                name: Some("Renamed Key".into()),
                data_limit_bytes: None,
            },
        )
        .await
        .unwrap();
        assert!(updated.partial);
        assert_eq!(updated.warning.as_deref(), Some(OUTLINE_READBACK_FAILED));
        let updated_json = serde_json::to_value(&updated).unwrap();
        assert_eq!(
            updated_json["key"],
            json!({ "id": "0", "name": "Renamed Key" }),
            "rename-only readback failure must not invent data_limit_bytes, port, or method"
        );

        // 4. Slow read-back after mutation applied returns partial warning, NOT an error.
        state.fail_readback.store(false, Ordering::SeqCst);
        state.readback_delay_ms.store(250, Ordering::SeqCst);
        let slow_updated = execute_outline_update_key_with_deadlines(
            &paths,
            Some("active"),
            OutlineUpdateKeyRequest {
                id: "0".into(),
                name: Some("Slow Readback Key".into()),
                data_limit_bytes: Some(Some(5_000_000_000)),
            },
            Duration::from_secs(5),
            Duration::from_millis(80),
        )
        .await
        .unwrap();
        assert!(slow_updated.partial);
        assert_eq!(
            slow_updated.warning.as_deref(),
            Some(OUTLINE_READBACK_FAILED)
        );
        let slow_json = serde_json::to_value(&slow_updated).unwrap();
        assert_eq!(
            slow_json["key"],
            json!({ "id": "0", "name": "Slow Readback Key", "data_limit_bytes": 5_000_000_000u64 })
        );
        // Confirm Shadowbox actually applied both changes.
        {
            let keys = state.keys.lock().unwrap();
            let k0 = keys.iter().find(|k| k["id"] == "0").unwrap();
            assert_eq!(k0["name"], "Slow Readback Key");
            assert_eq!(k0["dataLimit"]["bytes"], 5_000_000_000u64);
        }

        // 5. Partial update failure: rename succeeds, limit fails -> returns rename_applied: true.
        state.readback_delay_ms.store(0, Ordering::SeqCst);
        state.fail_limit.store(true, Ordering::SeqCst);
        let partial_err = execute_outline_update_key_with(
            &paths,
            Some("active"),
            OutlineUpdateKeyRequest {
                id: "0".into(),
                name: Some("Partial Rename".into()),
                data_limit_bytes: Some(Some(9_000_000_000)),
            },
        )
        .await
        .unwrap_err();
        assert!(partial_err.rename_applied);
        assert_eq!(partial_err.error.code(), OUTLINE_API_ERROR);
        {
            let keys = state.keys.lock().unwrap();
            let k0 = keys.iter().find(|k| k["id"] == "0").unwrap();
            assert_eq!(k0["name"], "Partial Rename");
        }

        server_handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mutation_waiting_on_mutex_fails_within_deadline() {
        let dir = env::temp_dir().join(format!("af-outline-mutex-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let paths = make_paths(&dir, false, None);

        let guard = OUTLINE_MUTATION_MUTEX.lock().await;
        let started = std::time::Instant::now();
        let err = execute_outline_delete_key_with_deadline(
            &paths,
            Some("active"),
            OutlineKeyIdRequest { id: "0".into() },
            Duration::from_millis(120),
        )
        .await
        .unwrap_err();
        let elapsed = started.elapsed();
        drop(guard);

        assert_eq!(err.code(), OUTLINE_UNAVAILABLE);
        assert!(
            err.to_string().contains("timed out"),
            "expected timeout error, got: {err}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "expected prompt deadline failure, elapsed: {elapsed:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
