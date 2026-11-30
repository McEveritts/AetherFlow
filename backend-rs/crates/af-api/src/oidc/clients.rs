use super::authorize::is_safe_redirect_uri;
use crate::auth::{api_error, blocking_response, AuthUser};
use crate::ws::extract_client_ip_for_peer;
use axum::extract::{Path, Request};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use rand::RngCore;
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};

/// Audit-log client IP resolved via `extract_client_ip_for_peer` using the TCP peer recorded by
/// `ConnectInfo` (`SEC-09`), so forwarding headers are trusted only from trusted proxies.
fn request_client_ip(req: &Request) -> String {
    let peer_ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|axum::extract::ConnectInfo(addr)| addr.ip());
    extract_client_ip_for_peer(req.headers(), peer_ip)
}

const REDIRECT_URI_ERROR: &str =
    "redirect_uris must use valid http or https URLs without credentials or fragments";
const REDIRECT_URI_WHITESPACE_ERROR: &str =
    "redirect_uris must not start or end with whitespace or contain control characters";

/// Client authentication method reported to the dashboard. Public clients (empty secret hash)
/// authenticate with PKCE only; confidential clients may use HTTP Basic (the RFC 7591 default)
/// or `client_secret_post`.
fn client_auth_method(is_public: bool) -> &'static str {
    if is_public {
        "none"
    } else {
        "client_secret_basic"
    }
}

fn client_json(
    id: &str,
    name: &str,
    redirect_uris: &[String],
    created_at: &str,
    secret_hash: &str,
) -> serde_json::Value {
    let is_public = secret_hash.trim().is_empty();
    serde_json::json!({
        "id": id,
        "name": name,
        "redirect_uris": redirect_uris,
        "created_at": created_at,
        "public": is_public,
        "token_endpoint_auth_method": client_auth_method(is_public),
    })
}

/// Shared by create and update so both accept exactly the same redirect URIs.
fn validate_redirect_uris(redirect_uris: &[String]) -> Result<(), &'static str> {
    // Authorization matches the stored string exactly, while URL parsing silently drops
    // surrounding whitespace and embedded tabs or newlines.
    if redirect_uris
        .iter()
        .any(|u| u.trim() != u || u.chars().any(char::is_control))
    {
        return Err(REDIRECT_URI_WHITESPACE_ERROR);
    }
    if redirect_uris.iter().any(|u| !is_safe_redirect_uri(u)) {
        return Err(REDIRECT_URI_ERROR);
    }
    Ok(())
}

/// Returns a new `(client_secret, SHA-256 hex hash)` pair. Only the hash is stored.
fn generate_client_secret() -> (String, String) {
    let mut secret_bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut secret_bytes);
    let secret = hex::encode(secret_bytes);
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    (secret, hex::encode(hasher.finalize()))
}

struct ClientAudit {
    actor: Option<AuthUser>,
    ip: String,
    user_agent: String,
}

impl ClientAudit {
    fn from_request(req: &Request) -> Self {
        Self {
            actor: req.extensions().get::<AuthUser>().cloned(),
            ip: request_client_ip(req),
            user_agent: req
                .headers()
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string(),
        }
    }

    fn record(&self, action: &str, client_id: &str, detail: &str) {
        if let Some(user) = &self.actor {
            af_db::record_audit(
                user.user_id,
                &user.username,
                action,
                "oidc_client",
                client_id,
                detail,
                &self.ip,
                &self.user_agent,
            );
        }
    }
}

fn client_db_error(message: &str) -> Response {
    api_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR", message)
}

fn client_not_found() -> Response {
    api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Client not found")
}

pub async fn get_oidc_clients() -> Response {
    blocking_response(get_oidc_clients_blocking).await
}

fn get_oidc_clients_blocking() -> Response {
    let Ok(conn) = af_db::get_read_conn() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to query clients",
        );
    };
    let mut stmt = match conn.prepare(
        "SELECT id, name, redirect_uris, COALESCE(created_at, ''), COALESCE(client_secret_hash, '') \
         FROM oidc_clients ORDER BY created_at DESC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Failed to query clients",
            );
        }
    };
    let rows = match stmt.query_map([], |r| {
        let uris_raw: String = r.get(2)?;
        let uris: Vec<String> = serde_json::from_str(&uris_raw).unwrap_or_default();
        Ok(client_json(
            &r.get::<_, String>(0)?,
            &r.get::<_, String>(1)?,
            &uris,
            &r.get::<_, String>(3)?,
            &r.get::<_, String>(4)?,
        ))
    }) {
        Ok(rows) => rows,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Failed to query clients",
            );
        }
    };
    let mut clients = Vec::new();
    for row in rows {
        match row {
            Ok(client) => clients.push(client),
            Err(_) => {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Failed to query clients",
                );
            }
        }
    }
    Json(serde_json::json!({ "clients": clients })).into_response()
}

pub async fn create_oidc_client(req: Request) -> Response {
    let actor = req.extensions().get::<AuthUser>().cloned();
    let ip = request_client_ip(&req);
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 64 * 1024).await else {
        return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid body");
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid JSON");
    };

    blocking_response(move || create_oidc_client_blocking(actor, ip, ua, body)).await
}

fn create_oidc_client_blocking(
    actor: Option<AuthUser>,
    ip: String,
    ua: String,
    body: serde_json::Value,
) -> Response {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let redirect_uris: Vec<String> = body
        .get("redirect_uris")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    if name.is_empty() || redirect_uris.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "name and at least one redirect_uri are required",
        );
    }
    if let Err(message) = validate_redirect_uris(&redirect_uris) {
        return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message);
    }

    let is_public = body
        .get("public")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || body
            .get("token_endpoint_auth_method")
            .and_then(|v| v.as_str())
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("none"));

    let mut id_bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut id_bytes);
    let client_id = hex::encode(id_bytes);
    let (client_secret, secret_hash_hex) = if is_public {
        (String::new(), String::new())
    } else {
        generate_client_secret()
    };
    let uris_json = serde_json::to_string(&redirect_uris).unwrap_or_else(|_| "[]".to_string());

    let Ok(conn) = af_db::get_conn() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Database unavailable",
        );
    };
    if conn
        .execute(
            "INSERT INTO oidc_clients (id, client_secret_hash, name, redirect_uris) VALUES (?1, ?2, ?3, ?4)",
            params![client_id, secret_hash_hex, name, uris_json],
        )
        .is_err()
    {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to create client",
        );
    }

    drop(conn);
    if let Some(u) = actor {
        af_db::record_audit(
            u.user_id,
            &u.username,
            "oidc_client_create",
            "oidc_client",
            &client_id,
            &format!("name={}", name),
            &ip,
            &ua,
        );
    }

    (
        StatusCode::CREATED,
        Json(serde_json::json!({
            "client_id": client_id,
            "client_secret": client_secret,
            "name": name,
            "redirect_uris": redirect_uris,
            "message": "Save the client_secret now — it cannot be retrieved later",
        })),
    )
        .into_response()
}

pub async fn delete_oidc_client(Path(client_id): Path<String>, req: Request) -> Response {
    blocking_response(move || delete_oidc_client_blocking(client_id, req)).await
}

fn delete_oidc_client_blocking(client_id: String, req: Request) -> Response {
    if client_id.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Client ID is required",
        );
    }
    let actor = req.extensions().get::<AuthUser>().cloned();
    let ip = request_client_ip(&req);
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let Ok(mut conn) = af_db::get_conn() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to delete client",
        );
    };

    let tx = match conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Failed to delete client",
            );
        }
    };

    let affected = match tx.execute("DELETE FROM oidc_clients WHERE id = ?1", params![client_id]) {
        Ok(n) => n,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Failed to delete client",
            );
        }
    };
    if affected == 0 {
        return api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Client not found");
    }

    for stmt in [
        "UPDATE oidc_refresh_tokens SET revoked = 1 WHERE client_id = ?1",
        "DELETE FROM oidc_auth_codes WHERE client_id = ?1",
        "DELETE FROM oidc_device_codes WHERE client_id = ?1",
        "DELETE FROM oidc_consents WHERE client_id = ?1",
    ] {
        if tx.execute(stmt, params![client_id]).is_err() {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Failed to revoke client artifacts",
            );
        }
    }
    if tx.commit().is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to commit client deletion",
        );
    }

    drop(conn);
    if let Some(u) = actor {
        af_db::record_audit(
            u.user_id,
            &u.username,
            "oidc_client_delete",
            "oidc_client",
            &client_id,
            "",
            &ip,
            &ua,
        );
    }

    Json(serde_json::json!({ "message": "Client deleted and tokens revoked" })).into_response()
}

pub async fn update_oidc_client(Path(client_id): Path<String>, req: Request) -> Response {
    let audit = ClientAudit::from_request(&req);
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 64 * 1024).await else {
        return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid body");
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid JSON");
    };

    blocking_response(move || update_oidc_client_blocking(client_id, audit, body)).await
}

/// Parses the optional `name` and `redirect_uris` fields of an update; `null` means unchanged.
fn parse_client_update(
    body: &serde_json::Value,
) -> Result<(Option<String>, Option<Vec<String>>), &'static str> {
    let name = match body.get("name") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let name = value.as_str().map(str::trim).unwrap_or("");
            if name.is_empty() {
                return Err("name must be a non-empty string");
            }
            Some(name.to_string())
        }
    };
    let redirect_uris = match body.get("redirect_uris") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let uris: Vec<String> = serde_json::from_value(value.clone())
                .map_err(|_| "redirect_uris must be a list of strings")?;
            if uris.is_empty() {
                return Err("at least one redirect_uri is required");
            }
            validate_redirect_uris(&uris)?;
            Some(uris)
        }
    };
    if name.is_none() && redirect_uris.is_none() {
        return Err("name or redirect_uris is required");
    }
    Ok((name, redirect_uris))
}

fn update_oidc_client_blocking(
    client_id: String,
    audit: ClientAudit,
    body: serde_json::Value,
) -> Response {
    let (name, redirect_uris) = match parse_client_update(&body) {
        Ok(update) => update,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
    };
    let uris_json = match redirect_uris
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
    {
        Ok(json) => json,
        Err(_) => return client_db_error("Failed to update client"),
    };

    let Ok(mut conn) = af_db::get_conn() else {
        return client_db_error("Database unavailable");
    };
    let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) else {
        return client_db_error("Failed to update client");
    };
    match tx.execute(
        "UPDATE oidc_clients SET name = COALESCE(?2, name), redirect_uris = COALESCE(?3, redirect_uris) WHERE id = ?1",
        params![client_id, name, uris_json],
    ) {
        Ok(0) => return client_not_found(),
        Ok(_) => {}
        Err(_) => return client_db_error("Failed to update client"),
    }
    let updated = tx.query_row(
        "SELECT name, redirect_uris, COALESCE(created_at, ''), COALESCE(client_secret_hash, '') FROM oidc_clients WHERE id = ?1",
        params![client_id],
        |r| {
            let uris: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default();
            Ok(client_json(
                &client_id,
                &r.get::<_, String>(0)?,
                &uris,
                &r.get::<_, String>(2)?,
                &r.get::<_, String>(3)?,
            ))
        },
    );
    let Ok(updated) = updated else {
        return client_db_error("Failed to update client");
    };
    if tx.commit().is_err() {
        return client_db_error("Failed to update client");
    }
    drop(conn);

    let mut changed = Vec::new();
    if let Some(name) = &name {
        changed.push(format!("name={name}"));
    }
    if let Some(uris) = &redirect_uris {
        changed.push(format!("redirect_uris={}", uris.join(" ")));
    }
    audit.record("oidc_client_update", &client_id, &changed.join(", "));

    Json(updated).into_response()
}

pub async fn rotate_oidc_client_secret(Path(client_id): Path<String>, req: Request) -> Response {
    let audit = ClientAudit::from_request(&req);
    blocking_response(move || rotate_oidc_client_secret_blocking(client_id, audit)).await
}

/// Replaces a confidential client's secret. Issued tokens, codes, and consents stay valid.
fn rotate_oidc_client_secret_blocking(client_id: String, audit: ClientAudit) -> Response {
    let Ok(mut conn) = af_db::get_conn() else {
        return client_db_error("Database unavailable");
    };
    let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) else {
        return client_db_error("Failed to rotate secret");
    };
    let stored_hash = tx
        .query_row(
            "SELECT COALESCE(client_secret_hash, '') FROM oidc_clients WHERE id = ?1",
            params![client_id],
            |r| r.get::<_, String>(0),
        )
        .optional();
    match stored_hash {
        Ok(Some(hash)) if hash.trim().is_empty() => {
            return api_error(
                StatusCode::CONFLICT,
                "PUBLIC_CLIENT",
                "Public clients have no secret to rotate",
            )
        }
        Ok(Some(_)) => {}
        Ok(None) => return client_not_found(),
        Err(_) => return client_db_error("Failed to rotate secret"),
    }
    let (client_secret, secret_hash) = generate_client_secret();
    if tx
        .execute(
            "UPDATE oidc_clients SET client_secret_hash = ?2 WHERE id = ?1",
            params![client_id, secret_hash],
        )
        .is_err()
        || tx.commit().is_err()
    {
        return client_db_error("Failed to rotate secret");
    }
    drop(conn);
    audit.record("oidc_client_rotate_secret", &client_id, "");

    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "client_id": client_id,
            "client_secret": client_secret,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod client_ip_tests {
    use super::request_client_ip;
    use axum::body::Body;
    use axum::extract::{ConnectInfo, Request};
    use std::net::SocketAddr;

    fn request(peer: &str, xff: &str) -> Request {
        Request::builder()
            .uri("/api/v1/admin/oidc/clients")
            .header("x-forwarded-for", xff)
            .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()))
            .body(Body::empty())
            .unwrap()
    }

    #[test]
    fn sec09_oidc_audit_ip_ignores_spoofed_forwarding_from_untrusted_peer() {
        if std::env::var("TRUSTED_PROXIES").is_ok_and(|v| !v.trim().is_empty()) {
            return;
        }
        assert_eq!(
            request_client_ip(&request("203.0.113.9:5000", "1.2.3.4")),
            "203.0.113.9"
        );
        assert_eq!(
            request_client_ip(&request("127.0.0.1:5000", "198.51.100.7")),
            "198.51.100.7"
        );
    }
}
