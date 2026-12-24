//! Admin-only Outline VPN key management endpoints (`/api/v1/admin/network/outline/*`).
//!
//! Every route requires a local administrator session (never peer-delegable),
//! returns `Cache-Control: no-store`, validates all input before contacting
//! the privileged runner, and audits every mutation and access-URL reveal.
//! The API process never reads `/etc/outlinevpn/manager-config.json`.

use crate::auth::{api_error, AuthUser, PeerPrincipal};
use crate::ws::extract_client_ip;
use af_models::api_network as api;
use af_runner::{
    dispatch_outline_create_key, dispatch_outline_delete_key, dispatch_outline_list_keys,
    dispatch_outline_reveal_key, dispatch_outline_status, dispatch_outline_update_key,
    validate_outline_data_limit, validate_outline_key_id, validate_outline_key_name,
    OutlineAccessKey, OutlineAccessUrlResponse, OutlineCreateKeyRequest, OutlineCreateKeyResponse,
    OutlineKeyResponse, OutlineKeyResult, OutlineKeysResponse, OutlineMessageResponse,
    OutlinePartialAccessKey, OutlineRunnerError, OutlineServerInfo, OutlineStatusResponse,
    OutlineUpdateKeyRequest, INVALID_OUTLINE_REQUEST,
};
use axum::body::Bytes;
use axum::extract::{Extension, Path};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use once_cell::sync::Lazy;
use serde::Serialize;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const OUTLINE_STATUS_CACHE_TTL: Duration = Duration::from_secs(3);

#[derive(Default)]
struct OutlineStatusCache {
    generation: u64,
    entry: Option<(
        String,
        Instant,
        Result<api::OutlineStatus, OutlineRunnerError>,
    )>,
}

static OUTLINE_STATUS_CACHE: Lazy<Mutex<OutlineStatusCache>> =
    Lazy::new(|| Mutex::new(OutlineStatusCache::default()));

async fn invalidate_outline_status_cache() {
    let mut cache = OUTLINE_STATUS_CACHE.lock().await;
    cache.generation = cache.generation.wrapping_add(1);
    cache.entry = None;
}

fn with_no_store(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

fn json_no_store<T: Serialize>(status: StatusCode, body: &T) -> Response {
    let mut response = (status, Json(body)).into_response();
    with_no_store(&mut response);
    response
}

fn error_no_store(status: StatusCode, code: &'static str, message: impl Into<String>) -> Response {
    let mut response = api_error(status, code, message);
    with_no_store(&mut response);
    response
}

fn runner_error_response(error: OutlineRunnerError) -> Response {
    let status = error.status_code();
    let code = error.code();
    let message = match &error {
        OutlineRunnerError::NotInstalled => "Outline VPN is not installed".to_string(),
        OutlineRunnerError::NotConfigured(msg) => msg.clone(),
        OutlineRunnerError::NotSupported => {
            "Outline management is not available on this server. Update AetherFlow to manage access keys.".to_string()
        }
        OutlineRunnerError::KeyNotFound => "Outline access key not found".to_string(),
        OutlineRunnerError::Unavailable(msg) => msg.clone(),
        OutlineRunnerError::ApiError(msg) => msg.clone(),
        OutlineRunnerError::InvalidRequest(msg) => msg.clone(),
    };
    error_no_store(status, code, message)
}

fn enforce_local_admin(
    auth_user: &AuthUser,
    peer: &Option<Extension<PeerPrincipal>>,
) -> Result<(), Box<Response>> {
    if let Err(mut response) = crate::auth::require_admin(auth_user) {
        with_no_store(&mut response);
        return Err(response);
    }
    if peer.is_some() {
        return Err(Box::new(error_no_store(
            StatusCode::FORBIDDEN,
            "PEER_ROUTE_FORBIDDEN",
            "Outline VPN management cannot be delegated to peers",
        )));
    }
    Ok(())
}

fn record_outline_audit(
    auth_user: &AuthUser,
    headers: &HeaderMap,
    action: &str,
    target_id: &str,
    details: &str,
) {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    af_db::record_audit(
        auth_user.user_id,
        &auth_user.username,
        action,
        "outline_key",
        target_id,
        details,
        &extract_client_ip(headers),
        ua,
    );
}

// The runner has its own types for its protocol. These functions name every
// field of both sides, so that a field added to one of them does not compile
// until someone decides whether the API should have it too.

fn status_body(status: OutlineStatusResponse) -> api::OutlineStatus {
    let OutlineStatusResponse {
        installed,
        service_state,
        configured,
        server,
        key_count,
        transfer_30d_bytes,
        error,
    } = status;
    api::OutlineStatus {
        installed,
        service_state,
        configured,
        server: server.map(server_body),
        key_count,
        transfer_30d_bytes,
        error,
    }
}

fn server_body(server: OutlineServerInfo) -> api::OutlineServer {
    let OutlineServerInfo {
        name,
        server_id,
        version,
        created_at,
        hostname_for_access_keys,
        port_for_new_access_keys,
        metrics_enabled,
        access_key_data_limit_bytes,
    } = server;
    api::OutlineServer {
        name,
        server_id,
        version,
        created_at,
        hostname_for_access_keys,
        port_for_new_access_keys,
        metrics_enabled,
        access_key_data_limit_bytes,
    }
}

fn key_body(key: OutlineAccessKey) -> api::OutlineKey {
    let OutlineAccessKey {
        id,
        name,
        port,
        method,
        data_limit_bytes,
        transfer_30d_bytes,
    } = key;
    api::OutlineKey {
        id,
        name,
        port,
        method,
        data_limit_bytes,
        transfer_30d_bytes,
    }
}

fn keys_body(keys: OutlineKeysResponse) -> api::OutlineKeyList {
    let OutlineKeysResponse { keys } = keys;
    api::OutlineKeyList {
        keys: keys.into_iter().map(key_body).collect(),
    }
}

fn created_body(created: OutlineCreateKeyResponse) -> api::OutlineCreatedKey {
    let OutlineCreateKeyResponse {
        key,
        access_url,
        warning,
    } = created;
    api::OutlineCreatedKey {
        key: key_body(key),
        access_url: access_url.into(),
        warning,
    }
}

fn updated_body(updated: OutlineKeyResponse) -> api::OutlineUpdatedKey {
    let OutlineKeyResponse {
        key,
        partial,
        warning,
    } = updated;
    let key = match key {
        OutlineKeyResult::Full(key) => key_body(key).into(),
        OutlineKeyResult::Partial(OutlinePartialAccessKey {
            id,
            name,
            data_limit_bytes,
        }) => api::OutlineKeyFields {
            id,
            name,
            data_limit_bytes,
            ..Default::default()
        },
    };
    api::OutlineUpdatedKey {
        key,
        partial,
        warning,
    }
}

fn message_body(message: OutlineMessageResponse) -> api::NetworkMessage {
    let OutlineMessageResponse { message } = message;
    api::NetworkMessage { message }
}

fn access_url_body(revealed: OutlineAccessUrlResponse) -> api::OutlineAccessUrl {
    let OutlineAccessUrlResponse { access_url } = revealed;
    api::OutlineAccessUrl {
        access_url: access_url.into(),
    }
}

pub(crate) async fn get_outline_status(
    Extension(auth_user): Extension<AuthUser>,
    peer: Option<Extension<PeerPrincipal>>,
) -> Response {
    if let Err(response) = enforce_local_admin(&auth_user, &peer) {
        return *response;
    }
    let socket = af_runner::runner_socket_path();
    let observed_gen = {
        let cache = OUTLINE_STATUS_CACHE.lock().await;
        if let Some((cached_socket, at, cached_result)) = &cache.entry {
            if *cached_socket == socket && at.elapsed() < OUTLINE_STATUS_CACHE_TTL {
                return match cached_result {
                    Ok(cached_status) => json_no_store(StatusCode::OK, cached_status),
                    Err(cached_error) => runner_error_response(cached_error.clone()),
                };
            }
        }
        cache.generation
    };
    let result = dispatch_outline_status().await.map(status_body);
    {
        // Cache both clean responses and error responses briefly (3 s) so hung-Shadowbox
        // polls are not multiplied across open tabs. Mutations still invalidate immediately.
        let mut cache = OUTLINE_STATUS_CACHE.lock().await;
        if cache.generation == observed_gen {
            cache.entry = Some((socket, Instant::now(), result.clone()));
        }
    }
    match result {
        Ok(status) => json_no_store(StatusCode::OK, &status),
        Err(error) => runner_error_response(error),
    }
}

pub(crate) async fn list_outline_keys(
    Extension(auth_user): Extension<AuthUser>,
    peer: Option<Extension<PeerPrincipal>>,
) -> Response {
    if let Err(response) = enforce_local_admin(&auth_user, &peer) {
        return *response;
    }
    match dispatch_outline_list_keys().await {
        Ok(keys) => json_no_store(StatusCode::OK, &keys_body(keys)),
        Err(error) => runner_error_response(error),
    }
}

pub(crate) async fn create_outline_key(
    Extension(auth_user): Extension<AuthUser>,
    peer: Option<Extension<PeerPrincipal>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = enforce_local_admin(&auth_user, &peer) {
        return *response;
    }
    let payload: api::OutlineCreateKey = if body.is_empty() {
        api::OutlineCreateKey::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(_) => {
                return error_no_store(
                    StatusCode::BAD_REQUEST,
                    INVALID_OUTLINE_REQUEST,
                    "Invalid JSON payload for Outline key creation",
                );
            }
        }
    };
    let name = match payload.name {
        Some(raw) => match validate_outline_key_name(&raw) {
            Ok(valid) => Some(valid),
            Err(error) => return runner_error_response(error),
        },
        None => None,
    };

    let req = OutlineCreateKeyRequest { name };
    let result = dispatch_outline_create_key(&req).await;
    invalidate_outline_status_cache().await;
    match result {
        Ok(created) => {
            let detail = created
                .warning
                .as_deref()
                .map(|w| format!("warning={w}"))
                .unwrap_or_default();
            record_outline_audit(
                &auth_user,
                &headers,
                "outline_access_key_create",
                &created.key.id,
                &detail,
            );
            json_no_store(StatusCode::CREATED, &created_body(created))
        }
        Err(error) => {
            record_outline_audit(
                &auth_user,
                &headers,
                "outline_access_key_create",
                "",
                &format!("failed:{}", error.code()),
            );
            runner_error_response(error)
        }
    }
}

pub(crate) async fn update_outline_key(
    Path(id): Path<String>,
    Extension(auth_user): Extension<AuthUser>,
    peer: Option<Extension<PeerPrincipal>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = enforce_local_admin(&auth_user, &peer) {
        return *response;
    }
    if let Err(error) = validate_outline_key_id(&id) {
        return runner_error_response(error);
    }
    let payload: api::OutlineUpdateKey = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return error_no_store(
                StatusCode::BAD_REQUEST,
                INVALID_OUTLINE_REQUEST,
                "Invalid JSON payload for Outline key update",
            );
        }
    };
    let name = match payload.name {
        Some(raw) => match validate_outline_key_name(&raw) {
            Ok(valid) => Some(valid),
            Err(error) => return runner_error_response(error),
        },
        None => None,
    };
    let data_limit_bytes = match payload.data_limit_bytes {
        Some(limit) => match validate_outline_data_limit(limit) {
            Ok(valid) => Some(valid),
            Err(error) => return runner_error_response(error),
        },
        None => None,
    };
    if name.is_none() && data_limit_bytes.is_none() {
        return error_no_store(
            StatusCode::BAD_REQUEST,
            INVALID_OUTLINE_REQUEST,
            "Provide name and/or data_limit_bytes to update",
        );
    }

    let renamed = name.is_some();
    let limit_changed = data_limit_bytes.is_some();
    let limit_detail = match data_limit_bytes {
        Some(Some(bytes)) => format!("bytes={bytes}"),
        Some(None) => "removed".to_string(),
        None => String::new(),
    };
    let req = OutlineUpdateKeyRequest {
        id: id.clone(),
        name,
        data_limit_bytes,
    };
    let result = dispatch_outline_update_key(&req).await;
    invalidate_outline_status_cache().await;
    match result {
        Ok(updated) => {
            let warn_suffix = updated
                .warning
                .as_deref()
                .map(|w| format!("warning={w}"))
                .unwrap_or_default();
            if renamed {
                let detail = if warn_suffix.is_empty() {
                    "completed".to_string()
                } else {
                    format!("completed {warn_suffix}")
                };
                record_outline_audit(
                    &auth_user,
                    &headers,
                    "outline_access_key_rename",
                    &id,
                    &detail,
                );
            }
            if limit_changed {
                let detail = if warn_suffix.is_empty() {
                    limit_detail
                } else {
                    format!("{limit_detail} {warn_suffix}")
                };
                record_outline_audit(
                    &auth_user,
                    &headers,
                    "outline_access_key_limit",
                    &id,
                    &detail,
                );
            }
            json_no_store(StatusCode::OK, &updated_body(updated))
        }
        Err(err) => {
            let fail_detail = format!("failed:{}", err.error.code());
            if renamed {
                let rename_detail = if err.rename_applied {
                    "completed"
                } else {
                    fail_detail.as_str()
                };
                record_outline_audit(
                    &auth_user,
                    &headers,
                    "outline_access_key_rename",
                    &id,
                    rename_detail,
                );
            }
            if limit_changed {
                record_outline_audit(
                    &auth_user,
                    &headers,
                    "outline_access_key_limit",
                    &id,
                    &format!("{limit_detail} {fail_detail}"),
                );
            }
            runner_error_response(err.error)
        }
    }
}

pub(crate) async fn delete_outline_key(
    Path(id): Path<String>,
    Extension(auth_user): Extension<AuthUser>,
    peer: Option<Extension<PeerPrincipal>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = enforce_local_admin(&auth_user, &peer) {
        return *response;
    }
    if let Err(error) = validate_outline_key_id(&id) {
        return runner_error_response(error);
    }
    let result = dispatch_outline_delete_key(&id).await;
    invalidate_outline_status_cache().await;
    match result {
        Ok(resp) => {
            record_outline_audit(&auth_user, &headers, "outline_access_key_revoke", &id, "");
            json_no_store(StatusCode::OK, &message_body(resp))
        }
        Err(error) => {
            record_outline_audit(
                &auth_user,
                &headers,
                "outline_access_key_revoke",
                &id,
                &format!("failed:{}", error.code()),
            );
            runner_error_response(error)
        }
    }
}

pub(crate) async fn reveal_outline_key_access_url(
    Path(id): Path<String>,
    Extension(auth_user): Extension<AuthUser>,
    peer: Option<Extension<PeerPrincipal>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = enforce_local_admin(&auth_user, &peer) {
        return *response;
    }
    if let Err(error) = validate_outline_key_id(&id) {
        return runner_error_response(error);
    }
    match dispatch_outline_reveal_key(&id).await {
        Ok(resp) => {
            record_outline_audit(&auth_user, &headers, "outline_access_key_reveal", &id, "");
            json_no_store(StatusCode::OK, &access_url_body(resp))
        }
        Err(error) => {
            record_outline_audit(
                &auth_user,
                &headers,
                "outline_access_key_reveal",
                &id,
                &format!("failed:{}", error.code()),
            );
            runner_error_response(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthUser, PeerPrincipal};
    use axum::http::Method;
    use serde_json::{json, Value};

    fn fake_admin() -> AuthUser {
        AuthUser {
            user_id: 71,
            username: "outline-api-admin".to_string(),
            role: "admin".to_string(),
            jti: "jti-outline-test".to_string(),
            plugin_id: None,
            plugin_scopes: Vec::new(),
        }
    }

    fn fake_peer() -> PeerPrincipal {
        PeerPrincipal {
            link_id: "link-1".to_string(),
            link_name: "peer-a".to_string(),
            local_server: "local".to_string(),
            grant_id: "grant-1".to_string(),
            run_as_user_id: 71,
            run_as_username: "peer:peer-a".to_string(),
            access: af_db::peers::AccessMap::default(),
            origin_operator: None,
            request_id: "req-outline-peer".to_string(),
        }
    }

    async fn read_body_json(resp: Response) -> (StatusCode, Option<String>, Value) {
        let status = resp.status();
        let cache = resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = axum::body::to_bytes(resp.into_body(), 16_384)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, cache, value)
    }

    #[tokio::test]
    async fn outline_handlers_reject_peer_principal_with_403_and_no_store() {
        let admin = Extension(fake_admin());
        let peer = Some(Extension(fake_peer()));
        let headers = HeaderMap::new();

        for resp in [
            get_outline_status(admin.clone(), peer.clone()).await,
            list_outline_keys(admin.clone(), peer.clone()).await,
            create_outline_key(admin.clone(), peer.clone(), headers.clone(), Bytes::new()).await,
            update_outline_key(
                Path("1".to_string()),
                admin.clone(),
                peer.clone(),
                headers.clone(),
                Bytes::from_static(br#"{"name":"x"}"#),
            )
            .await,
            delete_outline_key(
                Path("1".to_string()),
                admin.clone(),
                peer.clone(),
                headers.clone(),
            )
            .await,
            reveal_outline_key_access_url(Path("1".to_string()), admin, peer, headers).await,
        ] {
            let (status, cache, body) = read_body_json(resp).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(cache.as_deref(), Some("no-store"));
            assert_eq!(body["code"], "PEER_ROUTE_FORBIDDEN");
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outline_routes_enforce_admin_validation_sanitization_no_store_and_audit() {
        use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tower::ServiceExt;

        if run_plugin_test_in_subprocess() {
            return;
        }
        if std::env::var_os("AES_MASTER_KEY").is_none() {
            std::env::set_var("AES_MASTER_KEY", "ci-test-aes-key-exactly-32bytes!");
        }
        af_db::init_aes_key().unwrap();
        ensure_shared_test_db();
        let writer = af_db::get_conn().unwrap();
        writer
            .execute(
                "INSERT OR IGNORE INTO users (id, username, role) VALUES (71, 'outline-api-admin', 'admin'), (72, 'outline-api-user', 'user')",
                [],
            )
            .unwrap();
        drop(writer);

        let socket = std::env::temp_dir().join(format!(
            "af-ol-{}.sock",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let _ = std::fs::remove_file(&socket);
        std::env::set_var("AETHERFLOW_RUNNER_SOCK", &socket);
        invalidate_outline_status_cache().await;

        let replies = std::sync::Arc::new(std::sync::Mutex::new(
            vec![
                // 1. status (cached for 3 s)
                (
                    "/v1/outline/status",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({
                            "installed": true,
                            "service_state": "active",
                            "configured": true,
                            "server": {
                                "name": "Outline VPN",
                                "server_id": "srv-1",
                                "version": "1.12.3",
                                "created_at": "2026-01-01T00:00:00Z",
                                "hostname_for_access_keys": "vpn.example.com",
                                "port_for_new_access_keys": 28442,
                                "metrics_enabled": false,
                                "access_key_data_limit_bytes": null
                            },
                            "key_count": 1,
                            "transfer_30d_bytes": 4096
                        })
                        .to_string(),
                        error: String::new(),
                    }),
                ),
                // 2. list keys
                (
                    "/v1/outline/keys/list",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({
                            "keys": [{
                                "id": "1",
                                "name": "Laptop",
                                "port": 28442,
                                "method": "chacha20-ietf-poly1305",
                                "data_limit_bytes": null,
                                "transfer_30d_bytes": 4096
                            }]
                        })
                        .to_string(),
                        error: String::new(),
                    }),
                ),
                // 3. create key (with warning passthrough; also invalidates status cache)
                (
                    "/v1/outline/keys/create",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({
                            "key": {
                                "id": "2",
                                "name": "",
                                "port": 28442,
                                "method": "chacha20-ietf-poly1305",
                                "data_limit_bytes": null,
                                "transfer_30d_bytes": null
                            },
                            "access_url": "ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1#key-2",
                            "warning": "OUTLINE_RENAME_FAILED"
                        })
                        .to_string(),
                        error: String::new(),
                    }),
                ),
                // 3b. status after mutation (must hit runner because create invalidated cache)
                (
                    "/v1/outline/status",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({
                            "installed": true,
                            "service_state": "active",
                            "configured": true,
                            "server": {
                                "name": "Outline VPN",
                                "server_id": "srv-1",
                                "version": "1.12.3",
                                "created_at": "2026-01-01T00:00:00Z",
                                "hostname_for_access_keys": "vpn.example.com",
                                "port_for_new_access_keys": 28442,
                                "metrics_enabled": false,
                                "access_key_data_limit_bytes": null
                            },
                            "key_count": 2,
                            "transfer_30d_bytes": 4096
                        })
                        .to_string(),
                        error: String::new(),
                    }),
                ),
                // 4. update key (rename + limit)
                (
                    "/v1/outline/keys/update",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({
                            "key": {
                                "id": "2",
                                "name": "Work Phone",
                                "port": 28442,
                                "method": "chacha20-ietf-poly1305",
                                "data_limit_bytes": 10_000_000_000u64,
                                "transfer_30d_bytes": 0
                            }
                        })
                        .to_string(),
                        error: String::new(),
                    }),
                ),
                // 5. reveal access url
                (
                    "/v1/outline/keys/reveal",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({
                            "access_url": "ss://YWVzOjEyMw@vpn.example.com:28442/?outline=1#key-2"
                        })
                        .to_string(),
                        error: String::new(),
                    }),
                ),
                // 6. delete key
                (
                    "/v1/outline/keys/delete",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({ "message": "Outline access key revoked" }).to_string(),
                        error: String::new(),
                    }),
                ),
                // 7. error mapping: NOT_FOUND key
                (
                    "/v1/outline/keys/delete",
                    Some(af_models::RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: "OUTLINE_KEY_NOT_FOUND: Outline access key not found".to_string(),
                    }),
                ),
                // 8. error mapping: UNAVAILABLE
                (
                    "/v1/outline/keys/list",
                    Some(af_models::RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: "OUTLINE_UNAVAILABLE: Outline VPN service is inactive".to_string(),
                    }),
                ),
                // 9. partial update failure: rename applied, limit failed
                (
                    "/v1/outline/keys/update",
                    Some(af_models::RunnerResponse {
                        success: false,
                        output: r#"{"rename_applied":true}"#.to_string(),
                        error: "OUTLINE_API_ERROR: Outline management API returned HTTP 500"
                            .to_string(),
                    }),
                ),
                // 10. older runner missing /v1/outline/status (raw HTTP 404 empty body; cached 3 s)
                ("/v1/outline/status", None),
                // 11. status with Shadowbox error (also cached 3 s)
                (
                    "/v1/outline/status",
                    Some(af_models::RunnerResponse {
                        success: true,
                        output: json!({
                            "installed": true,
                            "service_state": "active",
                            "configured": true,
                            "server": null,
                            "key_count": null,
                            "transfer_30d_bytes": null,
                            "error": "Outline management API timed out"
                        })
                        .to_string(),
                        error: String::new(),
                    }),
                ),
            ]
            .into_iter()
            .collect::<std::collections::VecDeque<_>>(),
        ));

        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let replies_srv = replies.clone();
        let fake_runner = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 8192];
                let Ok(n) = stream.read(&mut buf).await else {
                    continue;
                };
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let (expected_path, reply) = replies_srv
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("unexpected extra runner request");
                assert!(
                    req.starts_with(&format!("POST {expected_path} ")),
                    "expected POST {expected_path}, got: {req}"
                );
                let raw = match reply {
                    Some(resp) => {
                        let body = serde_json::to_string(&resp).unwrap();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    None => {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    }
                };
                let _ = stream.write_all(raw.as_bytes()).await;
            }
        });

        let app = super::super::build_v1_router();
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, "outline-api-test".parse().unwrap());
        let (admin_jwt, _) = crate::auth::create_standard_jwt(71, &headers).unwrap();
        let (user_jwt, _) = crate::auth::create_standard_jwt(72, &headers).unwrap();

        let call = |token: &str, method: Method, uri: &str, body: Option<Value>| {
            let app = app.clone();
            let token = token.to_string();
            let uri = uri.to_string();
            async move {
                let mut builder = axum::http::Request::builder()
                    .method(method)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::USER_AGENT, "outline-api-test");
                let req_body = if let Some(val) = body {
                    builder = builder.header(header::CONTENT_TYPE, "application/json");
                    axum::body::Body::from(serde_json::to_vec(&val).unwrap())
                } else {
                    axum::body::Body::empty()
                };
                let resp = app.oneshot(builder.body(req_body).unwrap()).await.unwrap();
                read_body_json(resp).await
            }
        };

        // Non-admin rejected with 403 before touching runner.
        let (status, _, _) = call(
            &user_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Input validation rejects bad id / name / limit / empty update BEFORE touching runner.
        let (status, cache, body) = call(
            &admin_jwt,
            Method::POST,
            "/admin/network/outline/keys",
            Some(json!({ "name": "bad\nname" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "INVALID_OUTLINE_REQUEST");

        let (status, cache, body) = call(
            &admin_jwt,
            Method::PUT,
            "/admin/network/outline/keys/bad.id",
            Some(json!({ "name": "ok" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "INVALID_OUTLINE_REQUEST");

        let (status, cache, body) = call(
            &admin_jwt,
            Method::PUT,
            "/admin/network/outline/keys/2",
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "INVALID_OUTLINE_REQUEST");

        let (status, cache, body) = call(
            &admin_jwt,
            Method::PUT,
            "/admin/network/outline/keys/2",
            Some(json!({ "data_limit_bytes": 9_007_199_254_740_992u64 })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "INVALID_OUTLINE_REQUEST");

        // 1. GET status (first call hits runner; immediate second call hits 3 s API cache)
        let (status, cache, body) = call(
            &admin_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["installed"], true);
        assert_eq!(body["server"]["version"], "1.12.3");
        assert_eq!(body["key_count"], 1);

        let (status, cache, body) = call(
            &admin_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["key_count"], 1);

        // 2. GET keys
        let (status, cache, body) =
            call(&admin_jwt, Method::GET, "/admin/network/outline/keys", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["keys"].as_array().unwrap().len(), 1);
        assert!(body["keys"][0].get("password").is_none());
        assert!(body["keys"][0].get("accessUrl").is_none());

        // 3. POST create key -> 201 + warning passthrough + audit + status cache invalidation
        let (status, cache, body) = call(
            &admin_jwt,
            Method::POST,
            "/admin/network/outline/keys",
            Some(json!({ "name": "Phone" })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["key"]["id"], "2");
        assert_eq!(body["warning"], "OUTLINE_RENAME_FAILED");
        assert!(body["access_url"].as_str().unwrap().starts_with("ss://"));

        // 3b. GET status after mutation must bypass cache and see updated key_count=2
        let (status, cache, body) = call(
            &admin_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["key_count"], 2);

        // 4. PUT update key -> 200 + rename & limit audits
        let (status, cache, body) = call(
            &admin_jwt,
            Method::PUT,
            "/admin/network/outline/keys/2",
            Some(json!({ "name": "Work Phone", "data_limit_bytes": 10_000_000_000u64 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["key"]["name"], "Work Phone");
        assert_eq!(body["key"]["data_limit_bytes"], 10_000_000_000u64);

        // 5. POST reveal access-url -> 200 + audit
        let (status, cache, body) = call(
            &admin_jwt,
            Method::POST,
            "/admin/network/outline/keys/2/access-url",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert!(body["access_url"].as_str().unwrap().starts_with("ss://"));

        // 6. DELETE revoke -> 200 + audit
        let (status, cache, body) = call(
            &admin_jwt,
            Method::DELETE,
            "/admin/network/outline/keys/2",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert!(!body["message"].as_str().unwrap().is_empty());

        // 7. 404 OUTLINE_KEY_NOT_FOUND
        let (status, cache, body) = call(
            &admin_jwt,
            Method::DELETE,
            "/admin/network/outline/keys/99",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "OUTLINE_KEY_NOT_FOUND");

        // 8. 503 OUTLINE_UNAVAILABLE
        let (status, cache, body) =
            call(&admin_jwt, Method::GET, "/admin/network/outline/keys", None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "OUTLINE_UNAVAILABLE");

        // 9. Partial update failure (rename succeeded, limit failed) -> audits rename=completed AND limit=failed.
        let (status, cache, body) = call(
            &admin_jwt,
            Method::PUT,
            "/admin/network/outline/keys/55",
            Some(json!({ "name": "Renamed Ok", "data_limit_bytes": 5_000_000_000u64 })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "OUTLINE_API_ERROR");

        // 10. Older runner lacking /v1/outline/status (raw HTTP 404) -> 404 OUTLINE_NOT_SUPPORTED + cached 3 s.
        let (status, cache, body) = call(
            &admin_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "OUTLINE_NOT_SUPPORTED");

        // Second immediate status call hits the 3 s error cache without hitting the runner.
        let (status, cache, body) = call(
            &admin_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["code"], "OUTLINE_NOT_SUPPORTED");

        // 11. Status with Shadowbox error is also cached for 3 s.
        invalidate_outline_status_cache().await;
        let (status, cache, body) = call(
            &admin_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["error"], "Outline management API timed out");

        let (status, cache, body) = call(
            &admin_jwt,
            Method::GET,
            "/admin/network/outline/status",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["error"], "Outline management API timed out");

        assert!(
            replies.lock().unwrap().is_empty(),
            "expected all mocked runner replies to be consumed exactly once"
        );

        fake_runner.abort();
        let _ = std::fs::remove_file(&socket);

        // Verify all 5 audit actions were recorded for user 71, target_id '2', and no secret leaked into audit details.
        let conn = af_db::get_read_conn().unwrap();
        for action in [
            "outline_access_key_create",
            "outline_access_key_rename",
            "outline_access_key_limit",
            "outline_access_key_reveal",
            "outline_access_key_revoke",
        ] {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM admin_audit_log WHERE user_id = 71 AND action = ?1 AND target_id = '2'",
                    [action],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "expected 1 audit entry for {action}");
        }
        // Verify failed mutation attempt (key '99' revoke -> OUTLINE_KEY_NOT_FOUND) was also audited.
        let failed_revoke_detail: String = conn
            .query_row(
                "SELECT detail FROM admin_audit_log WHERE user_id = 71 AND action = 'outline_access_key_revoke' AND target_id = '99'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(failed_revoke_detail, "failed:OUTLINE_KEY_NOT_FOUND");

        // Verify partial update failure on key '55' wrote rename=completed AND limit=failed.
        let partial_rename_detail: String = conn
            .query_row(
                "SELECT detail FROM admin_audit_log WHERE user_id = 71 AND action = 'outline_access_key_rename' AND target_id = '55'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(partial_rename_detail, "completed");
        let partial_limit_detail: String = conn
            .query_row(
                "SELECT detail FROM admin_audit_log WHERE user_id = 71 AND action = 'outline_access_key_limit' AND target_id = '55'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            partial_limit_detail,
            "bytes=5000000000 failed:OUTLINE_API_ERROR"
        );

        let leaked_secrets: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM admin_audit_log WHERE user_id = 71 AND detail LIKE '%ss://%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            leaked_secrets, 0,
            "audit details must never store access URLs"
        );
    }

    /// The API used to serialize the runner's types themselves.
    #[test]
    fn bodies_are_the_ones_the_old_code_sent() {
        fn assert_same(body: impl Serialize, old: impl Serialize) {
            assert_eq!(
                serde_json::to_string(&body).unwrap(),
                serde_json::to_string(&old).unwrap()
            );
        }
        let key = OutlineAccessKey {
            id: "1".into(),
            name: "Phone".into(),
            port: 443,
            method: "chacha20-ietf-poly1305".into(),
            data_limit_bytes: None,
            transfer_30d_bytes: Some(7),
        };
        let running = OutlineStatusResponse {
            installed: true,
            service_state: "active".into(),
            configured: true,
            server: Some(OutlineServerInfo {
                name: "Outline".into(),
                server_id: "id".into(),
                version: "1.12.3".into(),
                created_at: "2026-12-01T12:00:00Z".into(),
                hostname_for_access_keys: "vpn.example.com".into(),
                port_for_new_access_keys: 443,
                metrics_enabled: true,
                access_key_data_limit_bytes: Some(5),
            }),
            key_count: Some(1),
            transfer_30d_bytes: Some(7),
            error: None,
        };
        let failed = OutlineStatusResponse {
            server: None,
            key_count: None,
            transfer_30d_bytes: None,
            error: Some("unreachable".into()),
            ..running.clone()
        };
        for status in [running, failed] {
            assert_same(status_body(status.clone()), status);
        }
        let keys = OutlineKeysResponse {
            keys: vec![key.clone()],
        };
        assert_same(keys_body(keys.clone()), keys);
        for warning in [None, Some("OUTLINE_RENAME_FAILED".to_string())] {
            let created = OutlineCreateKeyResponse {
                key: key.clone(),
                access_url: "ss://synthetic".into(),
                warning,
            };
            assert_same(created_body(created.clone()), created);
        }
        let partial = |name: Option<&str>, data_limit_bytes| OutlineKeyResponse {
            key: OutlineKeyResult::Partial(OutlinePartialAccessKey {
                id: "1".into(),
                name: name.map(Into::into),
                data_limit_bytes,
            }),
            partial: true,
            warning: Some("OUTLINE_READBACK_FAILED".into()),
        };
        for updated in [
            OutlineKeyResponse {
                key: OutlineKeyResult::Full(key),
                partial: false,
                warning: None,
            },
            partial(Some("Tablet"), None),
            partial(None, Some(None)),
            partial(None, Some(Some(9))),
        ] {
            assert_same(updated_body(updated.clone()), updated);
        }
        let message = OutlineMessageResponse {
            message: "Outline access key revoked".into(),
        };
        assert_same(message_body(message.clone()), message);
        let revealed = OutlineAccessUrlResponse {
            access_url: "ss://synthetic".into(),
        };
        assert_same(access_url_body(revealed.clone()), revealed);
    }
}
