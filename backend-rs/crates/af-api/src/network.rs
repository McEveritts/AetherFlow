//! Admin VPN HTTP contracts. All host operations cross the privileged runner.
use crate::auth::{api_error, AuthUser};
use af_models::api_network::{
    NetworkDiagnostics, NetworkMessage, NetworkServiceRequest, NetworkServiceResponse,
    NetworkStatus, TailscaleConnectRequest, TailscaleConnectResponse, TailscalePeerList,
    TailscaleRoutesRequest, TailscaleRoutesResponse, TailscaleSettingsRequest, TailscaleState,
    TailscaleStatus, WireGuardKeyPair, WireGuardPeerChange, WireGuardPeerList,
    WireGuardPeerRequest, WireGuardState, WireGuardStatus,
};
use af_models::NetworkRunnerRequest;
use axum::extract::{Extension, Path, Query};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use once_cell::sync::Lazy;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

type CachedStatus = Option<(String, Instant, NetworkStatus)>;
static STATUS: Lazy<Mutex<CachedStatus>> = Lazy::new(|| Mutex::new(None));
#[cfg(test)]
mod tests;

fn response(status: StatusCode, body: impl Serialize) -> Response {
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn request(action: &str) -> NetworkRunnerRequest {
    NetworkRunnerRequest {
        action: action.into(),
        ..Default::default()
    }
}

fn failure(error: impl std::fmt::Display) -> Response {
    let message = error.to_string();
    let lower_message = message.to_ascii_lowercase();
    let (status, code) = if message.contains("NOT_FOUND:") {
        (StatusCode::NOT_FOUND, "NOT_FOUND")
    } else if message.contains("CONFLICT:") {
        (StatusCode::CONFLICT, "CONFLICT")
    } else if [
        "sun_len",
        "no such file",
        "connection refused",
        "privileged runner",
        "runner",
        "disabled",
        "unavailable",
        "connect",
        "socket",
    ]
    .iter()
    .any(|text| lower_message.contains(text))
    {
        (StatusCode::SERVICE_UNAVAILABLE, "NETWORK_OPERATION_FAILED")
    } else if [
        "Invalid",
        "invalid",
        "must be",
        "must have",
        "required",
        "At most",
        "Too many",
        "No Tailscale settings",
        "Client addresses",
        "Network and broadcast",
        "Use the advertise",
        "Select an exit",
        "Exit node must",
        "Peer name",
        "Endpoint must",
        "Disable SaveConfig",
    ]
    .iter()
    .any(|text| message.contains(text))
    {
        (StatusCode::BAD_REQUEST, "INVALID_NETWORK_CONFIGURATION")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "NETWORK_OPERATION_FAILED")
    };
    let mut result = api_error(status, code, message);
    result
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    result
}

async fn runner<T: DeserializeOwned>(req: &NetworkRunnerRequest) -> anyhow::Result<T> {
    let result = af_runner::dispatch_network_control(req).await?;
    parse_output(&req.action, &result.output)
}

fn parse_output<T: DeserializeOwned>(action: &str, output: &str) -> anyhow::Result<T> {
    serde_json::from_str(output).map_err(|error| {
        // Do not pass the parser's message on. It can quote the output, and the
        // output can hold a private key or a login link.
        tracing::warn!(
            action,
            category = ?error.classify(),
            column = error.column(),
            "Could not read the network runner response"
        );
        anyhow::anyhow!("Invalid network runner response")
    })
}

fn unavailable(error: &str) -> NetworkStatus {
    let message = format!(
        "Privileged VPN runner is unavailable: {error}. Check aetherflow-runner in Services."
    );
    NetworkStatus {
        platform: std::env::consts::OS.into(),
        runner_available: Some(false),
        checked_at: chrono::Utc::now().to_rfc3339(),
        wireguard_available: Some(false),
        tailscale_available: Some(false),
        wireguard: WireGuardStatus {
            state: WireGuardState::Error,
            error: Some(message.clone()),
            interface: "wg0".into(),
            service_state: "unknown".into(),
            ..Default::default()
        },
        tailscale: TailscaleStatus {
            state: TailscaleState::Error,
            error: Some(message),
            backend_state: "Unknown".into(),
            route_approval: "managed_in_admin_console".into(),
            service_state: "unknown".into(),
            ..Default::default()
        },
    }
}

async fn status() -> NetworkStatus {
    let socket = af_runner::runner_socket_path();
    let mut cache = STATUS.lock().await;
    if let Some((key, at, value)) = &*cache {
        if *key == socket && at.elapsed() < Duration::from_secs(3) {
            return value.clone();
        }
    }
    let value = match runner(&request("network_status")).await {
        Ok(value) => value,
        Err(error) => unavailable(&error.to_string()),
    };
    *cache = Some((socket, Instant::now(), value.clone()));
    value
}

async fn mutate<T: DeserializeOwned + Serialize>(
    req: NetworkRunnerRequest,
    user: AuthUser,
    created: bool,
) -> Response {
    let action = req.action.clone();
    let target = if req.public_key.is_empty() {
        req.subsystem.clone()
    } else {
        req.public_key.clone()
    };
    let result = runner::<T>(&req).await;
    // Invalidate on failures too: host-side recovery may have changed observed state.
    if action != "wg_keygen" {
        *STATUS.lock().await = None;
    }
    let success = result.is_ok();
    tokio::task::spawn_blocking(move || {
        af_db::record_audit(
            user.user_id,
            &user.username,
            &format!("network_{action}"),
            "network",
            &target,
            if success { "completed" } else { "failed" },
            "",
            "",
        )
    });
    match result {
        Ok(value) => response(
            if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            value,
        ),
        Err(error) => failure(error),
    }
}

pub async fn get_network_status() -> Response {
    response(StatusCode::OK, status().await)
}

fn provider_failure(error: Option<&str>) -> Response {
    failure(error.unwrap_or("VPN status unavailable"))
}

pub async fn get_wireguard_peers() -> Response {
    let WireGuardStatus {
        state,
        error,
        peers,
        ..
    } = status().await.wireguard;
    if state == WireGuardState::Error {
        return provider_failure(error.as_deref());
    }
    response(StatusCode::OK, WireGuardPeerList { peers })
}
pub async fn get_tailscale_peers() -> Response {
    let TailscaleStatus {
        state,
        error,
        peers,
        ..
    } = status().await.tailscale;
    if state == TailscaleState::Error {
        return provider_failure(error.as_deref());
    }
    response(StatusCode::OK, TailscalePeerList { peers })
}
pub async fn get_tailscale_status() -> Response {
    let tailscale = status().await.tailscale;
    if tailscale.state == TailscaleState::Error {
        return provider_failure(tailscale.error.as_deref());
    }
    response(StatusCode::OK, tailscale)
}
pub async fn tailscale_routes() -> Response {
    get_tailscale_status().await
}

pub async fn generate_wireguard_keys(Extension(user): Extension<AuthUser>) -> Response {
    mutate::<WireGuardKeyPair>(request("wg_keygen"), user, false).await
}

fn peer_request(action: &str, payload: WireGuardPeerRequest) -> NetworkRunnerRequest {
    NetworkRunnerRequest {
        action: action.into(),
        public_key: payload.public_key,
        allowed_ips: payload.allowed_ips,
        endpoint: payload.endpoint,
        options: json!({"name":payload.name,"persistent_keepalive":payload.persistent_keepalive}),
        ..Default::default()
    }
}

pub async fn add_wireguard_peer(
    Extension(user): Extension<AuthUser>,
    Json(payload): Json<WireGuardPeerRequest>,
) -> Response {
    mutate::<WireGuardPeerChange>(peer_request("wg_add_peer", payload), user, true).await
}

pub async fn update_wireguard_peer(
    Path(key): Path<String>,
    Extension(user): Extension<AuthUser>,
    Json(mut payload): Json<WireGuardPeerRequest>,
) -> Response {
    if !payload.public_key.is_empty() && payload.public_key != key {
        return failure("Invalid request: a peer public key cannot be changed");
    }
    payload.public_key = key;
    mutate::<WireGuardPeerChange>(peer_request("wg_update_peer", payload), user, false).await
}

pub async fn remove_wireguard_peer(
    Path(key): Path<String>,
    Extension(user): Extension<AuthUser>,
) -> Response {
    let mut req = request("wg_remove_peer");
    req.public_key = key;
    mutate::<WireGuardPeerChange>(req, user, false).await
}

pub async fn advertise_tailscale_routes(
    Extension(user): Extension<AuthUser>,
    Json(payload): Json<TailscaleRoutesRequest>,
) -> Response {
    let mut req = request("tailscale_set_routes");
    req.routes = payload.routes;
    mutate::<TailscaleRoutesResponse>(req, user, false).await
}

pub async fn tailscale_connect(
    Extension(user): Extension<AuthUser>,
    Json(payload): Json<TailscaleConnectRequest>,
) -> Response {
    let mut req = request("tailscale_connect");
    req.options = json!({"reauth":payload.reauth});
    mutate::<TailscaleConnectResponse>(req, user, false).await
}
pub async fn tailscale_disconnect(Extension(user): Extension<AuthUser>) -> Response {
    mutate::<NetworkMessage>(request("tailscale_disconnect"), user, false).await
}
pub async fn tailscale_logout(Extension(user): Extension<AuthUser>) -> Response {
    mutate::<NetworkMessage>(request("tailscale_logout"), user, false).await
}

pub async fn tailscale_settings(
    Extension(user): Extension<AuthUser>,
    Json(payload): Json<TailscaleSettingsRequest>,
) -> Response {
    if payload == TailscaleSettingsRequest::default() {
        return failure("Invalid request: no Tailscale settings supplied");
    }
    let mut req = request("tailscale_settings");
    // Leaves out the settings that were not supplied.
    req.options = json!(payload);
    mutate::<NetworkMessage>(req, user, false).await
}

pub async fn network_service(
    Path(provider): Path<String>,
    Extension(user): Extension<AuthUser>,
    Json(payload): Json<NetworkServiceRequest>,
) -> Response {
    if !matches!(provider.as_str(), "wireguard" | "tailscale")
        || !matches!(payload.action.as_str(), "start" | "stop" | "restart")
    {
        return failure("Invalid VPN service or action");
    }
    let mut req = request("network_service");
    req.subsystem = provider;
    req.options = json!({"service_action":payload.action});
    mutate::<NetworkServiceResponse>(req, user, false).await
}

#[derive(Deserialize)]
pub struct DiagnosticsQuery {
    provider: String,
}
pub async fn network_diagnostics(Query(query): Query<DiagnosticsQuery>) -> Response {
    if !matches!(query.provider.as_str(), "wireguard" | "tailscale") {
        return failure("Invalid VPN provider");
    }
    let mut req = request("network_diagnostics");
    req.subsystem = query.provider;
    match runner::<NetworkDiagnostics>(&req).await {
        Ok(value) => response(StatusCode::OK, value),
        Err(error) => failure(error),
    }
}
