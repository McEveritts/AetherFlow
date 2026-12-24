use crate::auth::{
    api_error, blocking_response, decode_session_claims, secure_cookie_enabled, AuthUser,
    PeerPrincipal, SubjectStatusError,
};
use crate::ws::{build_set_cookie, extract_client_ip_for_peer, extract_cookie};
use af_db::{SaveGoogleOAuthError, StoredGoogleOAuth};
use af_models::api_session::GoogleLoginStart;
use af_models::secret_zeroize::SecretString;
use axum::extract::{ConnectInfo, Query, Request};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use chrono::Utc;
use once_cell::sync::Lazy;
use rand::RngCore;
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fmt;
use std::net::{IpAddr, SocketAddr};

pub(super) fn safe_login_return_to(raw: &str) -> Option<String> {
    if raw.len() > 2048
        || !raw.starts_with('/')
        || raw.starts_with("//")
        || raw.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'\\')
    {
        return None;
    }
    let decoded = urlencoding::decode(raw).ok()?;
    if decoded.starts_with("//") || decoded.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\') {
        return None;
    }
    let url = url::Url::parse(&format!("https://aetherflow.invalid{raw}")).ok()?;
    if url.host_str() != Some("aetherflow.invalid") || url.path().starts_with("//") {
        return None;
    }
    Some(url[url::Position::BeforePath..].to_string())
}

fn google_return_to(headers: &HeaderMap) -> Option<String> {
    let cookie = extract_cookie(headers, "oauth2_return_to")?;
    safe_login_return_to(&urlencoding::decode(&cookie).ok()?)
}

fn google_login_location(headers: &HeaderMap, parameter: &str, value: &str) -> String {
    let mut location = format!("/login?{parameter}={}", urlencoding::encode(value));
    if let Some(destination) = google_return_to(headers) {
        location.push_str(&format!("&return_to={}", urlencoding::encode(&destination)));
    }
    location
}

fn clear_google_cookies(response: &mut Response) {
    for name in ["oauth2_state", "oauth2_return_to"] {
        let cookie = build_set_cookie(name, "", 0, "Lax", secure_cookie_enabled(), true);
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
}

fn google_login_error(headers: &HeaderMap, error: &str) -> Response {
    Redirect::temporary(&google_login_location(headers, "error", error)).into_response()
}

struct GoogleConfig {
    client_id: String,
    client_secret: SecretString,
    redirect_uri: String,
}

impl fmt::Debug for GoogleConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleConfig")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                if self.client_secret.is_empty() {
                    &"<unset>"
                } else {
                    &"[REDACTED]"
                },
            )
            .field("redirect_uri", &self.redirect_uri)
            .finish()
    }
}

impl GoogleConfig {
    fn validate_and_build(
        client_id: String,
        client_secret: SecretString,
        redirect_uri: String,
    ) -> Option<Self> {
        (!client_id.trim().is_empty()
            && !client_secret.expose_secret().trim().is_empty()
            && redirect_uri.trim() == redirect_uri
            && super::authorize::is_safe_redirect_uri(&redirect_uri))
        .then_some(Self {
            client_id,
            client_secret,
            redirect_uri,
        })
    }

    fn load_from_env() -> Option<Self> {
        let client_id = env::var("GOOGLE_CLIENT_ID").ok()?;
        let client_secret = SecretString::new(env::var("GOOGLE_CLIENT_SECRET").ok()?);
        let redirect_uri = env::var("GOOGLE_REDIRECT_URI").ok()?;
        Self::validate_and_build(client_id, client_secret, redirect_uri)
    }

    fn load() -> Option<Self> {
        match af_db::load_google_oauth_config() {
            Ok(Some(StoredGoogleOAuth::Configured(cfg))) => {
                Self::validate_and_build(cfg.client_id, cfg.client_secret, cfg.redirect_uri)
            }
            Ok(Some(StoredGoogleOAuth::SecretDecryptFailed { .. })) => None,
            Ok(Some(StoredGoogleOAuth::Unconfigured)) | Ok(None) => Self::load_from_env(),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "Failed to load Google OAuth configuration from SQLite; failing closed"
                );
                None
            }
        }
    }
}

pub(crate) fn google_login_available() -> bool {
    GoogleConfig::load().is_some()
}

/// Admin summary of Google sign-in configuration without ever revealing stored or environment
/// client secrets (nor exposing environment client IDs or allowlists).
pub(super) fn google_login_summary() -> serde_json::Value {
    let env_cfg = GoogleConfig::load_from_env();
    let env_configured = env_cfg.is_some();
    match af_db::load_google_oauth_config() {
        Ok(Some(StoredGoogleOAuth::Configured(cfg))) => {
            let redirect = (!cfg.redirect_uri.trim().is_empty()).then(|| cfg.redirect_uri.clone());
            let valid = GoogleConfig::validate_and_build(
                cfg.client_id.clone(),
                cfg.client_secret,
                cfg.redirect_uri,
            )
            .is_some();
            serde_json::json!({
                "configured": valid,
                "source": "database",
                "redirectUri": redirect,
                "clientId": cfg.client_id,
                "hasClientSecret": true,
                "allowedEmails": cfg.allowed_emails,
                "allowedDomains": cfg.allowed_domains,
                "envConfigured": env_configured,
            })
        }
        Ok(Some(StoredGoogleOAuth::SecretDecryptFailed {
            client_id,
            redirect_uri,
            allowed_emails,
            allowed_domains,
        })) => {
            let redirect = (!redirect_uri.trim().is_empty()).then_some(redirect_uri);
            serde_json::json!({
                "configured": false,
                "source": "database",
                "redirectUri": redirect,
                "clientId": client_id,
                "hasClientSecret": false,
                "allowedEmails": allowed_emails,
                "allowedDomains": allowed_domains,
                "envConfigured": env_configured,
            })
        }
        Ok(Some(StoredGoogleOAuth::Unconfigured)) | Ok(None) => {
            if let Some(env) = env_cfg {
                serde_json::json!({
                    "configured": true,
                    "source": "env",
                    "redirectUri": env.redirect_uri,
                    "clientId": "",
                    "hasClientSecret": false,
                    "allowedEmails": "",
                    "allowedDomains": "",
                    "envConfigured": true,
                })
            } else {
                serde_json::json!({
                    "configured": false,
                    "source": "none",
                    "redirectUri": serde_json::Value::Null,
                    "clientId": "",
                    "hasClientSecret": false,
                    "allowedEmails": "",
                    "allowedDomains": "",
                    "envConfigured": false,
                })
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "Failed to summarize Google OAuth configuration");
            serde_json::json!({
                "configured": false,
                "source": "none",
                "redirectUri": serde_json::Value::Null,
                "clientId": "",
                "hasClientSecret": false,
                "allowedEmails": "",
                "allowedDomains": "",
                "envConfigured": env_configured,
            })
        }
    }
}

pub async fn google_login(Query(q): Query<HashMap<String, String>>) -> Response {
    let destination = q
        .get("return_to")
        .and_then(|value| safe_login_return_to(value));
    let as_json = q.get("format").is_some_and(|value| value == "json");
    let config = tokio::task::spawn_blocking(GoogleConfig::load)
        .await
        .ok()
        .flatten();
    let Some(config) = config else {
        if as_json {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "GOOGLE_UNAVAILABLE",
                "Google sign-in is unavailable",
            );
        }
        let mut location = String::from("/login?error=google_unavailable");
        if let Some(destination) = destination {
            location.push_str(&format!("&return_to={}", urlencoding::encode(&destination)));
        }
        return Redirect::temporary(&location).into_response();
    };

    let mut state_bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut state_bytes);
    let state = hex::encode(state_bytes);

    let cookie = build_set_cookie(
        "oauth2_state",
        &state,
        600,
        "Lax",
        secure_cookie_enabled(),
        true,
    );
    let auth_url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope=openid%20email%20profile&state={}&access_type=offline&prompt=consent",
        urlencoding::encode(&config.client_id),
        urlencoding::encode(&config.redirect_uri),
        state
    );

    let mut resp = if as_json {
        Json(GoogleLoginStart {
            authorization_url: auth_url,
        })
        .into_response()
    } else {
        Redirect::temporary(&auth_url).into_response()
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(header::SET_COOKIE, hv);
    }
    // Keep continuation out of the external provider URL; clear any stale value.
    let continuation = destination
        .as_deref()
        .map(urlencoding::encode)
        .unwrap_or_default();
    let cookie = build_set_cookie(
        "oauth2_return_to",
        &continuation,
        if destination.is_some() { 600 } else { -1 },
        "Lax",
        secure_cookie_enabled(),
        true,
    );
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(header::SET_COOKIE, hv);
    }
    resp
}

static GOOGLE_HTTP_CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

pub async fn google_callback(
    connect_info: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    // SEC-09: carry the real TCP peer so login history uses `extract_client_ip_for_peer`.
    let peer_ip = connect_info.map(|ConnectInfo(addr)| addr.ip());
    let mut response = complete_google_callback(headers, peer_ip, q).await;
    clear_google_cookies(&mut response);
    response
}

pub(super) fn valid_google_state(state: &str, cookie_state: &str) -> bool {
    // google_login generates cryptographic randomness and encodes it as hex.
    state.len() >= 16
        && state.bytes().all(|byte| byte.is_ascii_hexdigit())
        && af_models::constant_time_eq(state.as_bytes(), cookie_state.as_bytes())
}

async fn complete_google_callback(
    headers: HeaderMap,
    peer_ip: Option<IpAddr>,
    q: HashMap<String, String>,
) -> Response {
    if let Some(err_param) = q.get("error") {
        if !err_param.is_empty() {
            return google_login_error(&headers, err_param);
        }
    }

    let code = q.get("code").cloned().unwrap_or_default();
    let state = q.get("state").cloned().unwrap_or_default();
    let cookie_state = extract_cookie(&headers, "oauth2_state").unwrap_or_default();
    if !valid_google_state(&state, &cookie_state) {
        return google_login_error(&headers, "invalid_state");
    }

    let config = tokio::task::spawn_blocking(GoogleConfig::load)
        .await
        .ok()
        .flatten();
    let Some(config) = config else {
        return google_login_error(&headers, "google_unavailable");
    };

    let client = &*GOOGLE_HTTP_CLIENT;
    let token_res = client
        .post("https://oauth2.googleapis.com/token")
        .form(&[
            ("code", code.as_str()),
            ("client_id", config.client_id.as_str()),
            ("client_secret", config.client_secret.expose_secret()),
            ("redirect_uri", config.redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await;

    let Ok(resp) = token_res else {
        return google_login_error(&headers, "token_exchange_failed");
    };
    if !resp.status().is_success() {
        return google_login_error(&headers, "token_exchange_failed");
    }

    let Ok(token_json) = resp.json::<serde_json::Value>().await else {
        return google_login_error(&headers, "token_exchange_failed");
    };
    let access_token = token_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if access_token.is_empty() {
        return google_login_error(&headers, "no_access_token");
    }

    let Ok(info_resp) = client
        .get("https://www.googleapis.com/oauth2/v2/userinfo")
        .bearer_auth(access_token)
        .send()
        .await
    else {
        return google_login_error(&headers, "userinfo_failed");
    };
    let info_resp_status_success = info_resp.status().is_success();
    let Ok(user_info) = info_resp.json::<serde_json::Value>().await else {
        return google_login_error(&headers, "userinfo_failed");
    };

    if !info_resp_status_success {
        return google_login_error(&headers, "userinfo_failed");
    }
    blocking_response(move || complete_google_login(&headers, peer_ip, &user_info)).await
}

pub(super) fn google_email_allowed(email: &str, emails: &str, domains: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let entries = |list: &str| {
        list.split(|c: char| c == ',' || c.is_whitespace())
            .filter(|item| !item.is_empty())
            .map(str::to_ascii_lowercase)
            .collect::<HashSet<_>>()
    };
    entries(emails).contains(&email.to_ascii_lowercase())
        || entries(domains).contains(&domain.to_ascii_lowercase())
}

pub(super) fn resolve_google_user(
    conn: &rusqlite::Connection,
    info: &serde_json::Value,
    emails: &str,
    domains: &str,
    authenticated_user_id: Option<i64>,
) -> anyhow::Result<Option<(i64, bool)>> {
    let google_id = info.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let email = info
        .get("email")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let verified = info
        .get("verified_email")
        .or_else(|| info.get("email_verified"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if google_id.is_empty() || email.is_empty() || !verified {
        return Ok(None);
    }
    let avatar = info.get("picture").and_then(|v| v.as_str()).unwrap_or("");
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let has_account_type = crate::auth::column_exists(&tx, "users", "account_type")?;
    let human_clause = if has_account_type {
        " AND COALESCE(account_type, 'human') = 'human'"
    } else {
        ""
    };
    let existing: Option<(i64, bool)> = tx
        .query_row(
            &format!("SELECT id, COALESCE(totp_enabled, 0) FROM users WHERE google_id = ?1{human_clause}"),
            params![google_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let user = if let Some(user) = existing {
        // Preserve configured role, username and email for a previously linked identity.
        tx.execute(
            "UPDATE users SET avatar_url = ?1 WHERE id = ?2",
            params![avatar, user.0],
        )?;
        user
    } else {
        let matches: i64 = tx.query_row(
            &format!("SELECT COUNT(*) FROM users WHERE email = ?1 COLLATE NOCASE{human_clause}"),
            params![email],
            |r| r.get(0),
        )?;
        if matches > 1 {
            return Ok(None);
        }
        if matches == 1 {
            let has_pw_col = crate::auth::column_exists(&tx, "users", "password_hash")?;
            let (id, linked, mfa, pw_hash): (i64, String, bool, String) = if has_pw_col {
                tx.query_row(
                    &format!("SELECT id, COALESCE(google_id, ''), COALESCE(totp_enabled, 0), COALESCE(password_hash, '') FROM users WHERE email = ?1 COLLATE NOCASE{human_clause}"),
                    params![email],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?
            } else {
                tx.query_row(
                    &format!("SELECT id, COALESCE(google_id, ''), COALESCE(totp_enabled, 0) FROM users WHERE email = ?1 COLLATE NOCASE{human_clause}"),
                    params![email],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, String::new())),
                )?
            };
            if !linked.is_empty() {
                return Ok(None);
            }
            // Never auto-bind a Google identity to an existing password-bearing local account
            // unless the caller is already authenticated as that local user; otherwise an attacker
            // can pre-set a victim's email on their own password-protected account and retain access.
            if !pw_hash.trim().is_empty() && authenticated_user_id != Some(id) {
                return Ok(None);
            }
            tx.execute(
                "UPDATE users SET google_id = ?1, avatar_url = ?2 WHERE id = ?3 AND COALESCE(google_id, '') = ''",
                params![google_id, avatar, id],
            )?;
            (id, mfa)
        } else {
            if !google_email_allowed(email, emails, domains) {
                return Ok(None);
            }
            let prefix: String = email
                .split('@')
                .next()
                .unwrap_or("user")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
                .take(48)
                .collect();
            let username = format!(
                "{}-{}",
                if prefix.is_empty() { "user" } else { &prefix },
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            );
            tx.execute(
                "INSERT INTO users (username, google_id, email, avatar_url, role) VALUES (?1, ?2, ?3, ?4, 'user')",
                params![username, google_id, email, avatar],
            )?;
            (tx.last_insert_rowid(), false)
        }
    };
    match crate::auth::load_active_human_subject(&tx, user.0) {
        Ok(_) => {}
        Err(SubjectStatusError::DbError) => {
            anyhow::bail!("Database error checking Google user status");
        }
        Err(SubjectStatusError::MissingOrPlugin | SubjectStatusError::Suspended) => {
            return Ok(None);
        }
    }
    tx.commit()?;
    Ok(Some(user))
}

fn resolve_google_allowlists(conn: &rusqlite::Connection) -> anyhow::Result<(String, String)> {
    match af_db::load_google_oauth_config_in_conn(conn)? {
        StoredGoogleOAuth::Configured(cfg) => Ok((cfg.allowed_emails, cfg.allowed_domains)),
        StoredGoogleOAuth::SecretDecryptFailed { .. } => {
            anyhow::bail!("Stored Google OAuth configuration cannot be decrypted")
        }
        StoredGoogleOAuth::Unconfigured => Ok((
            env::var("AETHERFLOW_GOOGLE_ALLOWED_EMAILS").unwrap_or_default(),
            env::var("AETHERFLOW_GOOGLE_ALLOWED_DOMAINS").unwrap_or_default(),
        )),
    }
}

pub(super) fn complete_google_login(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    info: &serde_json::Value,
) -> Response {
    let authenticated_user_id = crate::auth::resolve_raw_token(headers)
        .and_then(|raw| decode_session_claims(&raw, false).ok())
        .filter(|claims| {
            !claims.jti.is_empty()
                && !crate::auth::is_session_token_revoked_beyond_grace(&claims.jti, claims.user_id)
                && af_db::get_read_conn().ok().is_some_and(|c| {
                    crate::auth::load_active_human_subject(&c, claims.user_id)
                        .is_ok_and(|subj| claims.ver >= subj.sessions_revoked_after)
                })
        })
        .map(|claims| claims.user_id);
    enum GoogleLoginDecision {
        NotAuthorized,
        MfaChallenge(String),
        SessionIssued(String),
    }

    let outcome = (|| -> anyhow::Result<GoogleLoginDecision> {
        let mut conn = af_db::get_conn()?;
        let (allowed_emails, allowed_domains) = resolve_google_allowlists(&conn)?;
        let Some((user_id, mfa_hint)) = resolve_google_user(
            &conn,
            info,
            &allowed_emails,
            &allowed_domains,
            authenticated_user_id,
        )?
        else {
            return Ok(GoogleLoginDecision::NotAuthorized);
        };

        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let subj = match crate::auth::load_active_human_subject(&tx, user_id) {
            Ok(subj) => subj,
            Err(SubjectStatusError::DbError) => {
                anyhow::bail!("Database error checking Google user status");
            }
            Err(SubjectStatusError::MissingOrPlugin | SubjectStatusError::Suspended) => {
                return Ok(GoogleLoginDecision::NotAuthorized);
            }
        };
        let current_mfa: bool = if crate::auth::column_exists(&tx, "users", "totp_enabled")? {
            tx.query_row(
                "SELECT COALESCE(totp_enabled, 0) FROM users WHERE id = ?1",
                params![user_id],
                |r| r.get(0),
            )?
        } else {
            mfa_hint
        };

        if current_mfa {
            let mut bytes = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            let challenge = hex::encode(bytes);
            af_db::store_mfa_challenge_in_tx(
                &tx,
                &challenge,
                user_id,
                subj.sessions_revoked_after,
                std::time::Duration::from_secs(300),
            )?;
            tx.commit()?;
            return Ok(GoogleLoginDecision::MfaChallenge(challenge));
        }

        let (token, _) = crate::auth::create_session_jwt_in_conn(
            &tx,
            user_id,
            headers,
            Utc::now().timestamp(),
            None,
            subj.sessions_revoked_after,
        )
        .map_err(|_| anyhow::anyhow!("jwt_failed"))?;
        if crate::auth::table_exists(&tx, "login_history")? {
            if let Err(err) = tx.execute(
                "INSERT INTO login_history (user_id, ip_address, user_agent) VALUES (?1, ?2, ?3)",
                params![
                    user_id,
                    crate::ws::extract_client_ip_for_peer(headers, peer_ip),
                    headers
                        .get(header::USER_AGENT)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                ],
            ) {
                tracing::warn!(user_id, error = %err, "Failed to record Google login history");
            }
        }
        tx.commit()?;
        Ok(GoogleLoginDecision::SessionIssued(token))
    })();

    match outcome {
        Ok(GoogleLoginDecision::MfaChallenge(challenge)) => {
            Redirect::temporary(&google_login_location(headers, "mfa", &challenge)).into_response()
        }
        Ok(GoogleLoginDecision::SessionIssued(token)) => {
            let mut response =
                Redirect::temporary(google_return_to(headers).as_deref().unwrap_or("/"))
                    .into_response();
            crate::auth::set_session_cookie(&mut response, &token);
            response
        }
        Ok(GoogleLoginDecision::NotAuthorized) => google_login_error(headers, "not_authorized"),
        Err(e) if e.to_string() == "jwt_failed" => google_login_error(headers, "jwt_failed"),
        Err(_) => google_login_error(headers, "db_error"),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Admin Google OAuth Configuration Endpoints
// ─────────────────────────────────────────────────────────────────────────────

const MAX_GOOGLE_CONFIG_BODY_BYTES: usize = 16 * 1024;
const MAX_CLIENT_ID_BYTES: usize = 512;
const MAX_CLIENT_SECRET_BYTES: usize = 2048;
const MAX_REDIRECT_URI_BYTES: usize = 2048;
const MAX_ALLOWLIST_BYTES: usize = 8192;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateGoogleOAuthRequest {
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<SecretString>,
    pub redirect_uri: String,
    #[serde(default)]
    pub allowed_emails: String,
    #[serde(default)]
    pub allowed_domains: String,
}

impl fmt::Debug for UpdateGoogleOAuthRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret_state = match &self.client_secret {
            Some(s) if !s.is_empty() => "[REDACTED]",
            _ => "<unchanged>",
        };
        f.debug_struct("UpdateGoogleOAuthRequest")
            .field("client_id", &self.client_id)
            .field("client_secret", &secret_state)
            .field("redirect_uri", &self.redirect_uri)
            .field("allowed_emails", &self.allowed_emails)
            .field("allowed_domains", &self.allowed_domains)
            .finish()
    }
}

fn validate_client_id(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Client ID is required");
    }
    if trimmed.len() > MAX_CLIENT_ID_BYTES {
        return Err("Client ID must be 512 bytes or fewer");
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Client ID must not contain whitespace or control characters");
    }
    Ok(trimmed.to_string())
}

fn validate_client_secret(raw: Option<&SecretString>) -> Result<Option<&str>, &'static str> {
    let Some(secret) = raw else {
        return Ok(None);
    };
    let value = secret.expose_secret();
    if value.is_empty() {
        return Ok(None);
    }
    if value.trim().is_empty() {
        return Err("Client secret must not be whitespace-only");
    }
    if value.len() > MAX_CLIENT_SECRET_BYTES {
        return Err("Client secret must be 2048 bytes or fewer");
    }
    if value.chars().any(char::is_control) {
        return Err("Client secret must not contain control characters");
    }
    if value.starts_with("enc:v1:") {
        return Err("Client secret must be a plaintext secret, not an encrypted token");
    }
    Ok(Some(value))
}

fn validate_redirect_uri(raw: &str) -> Result<String, &'static str> {
    if raw.is_empty() {
        return Err("Redirect URI is required");
    }
    if raw.len() > MAX_REDIRECT_URI_BYTES {
        return Err("Redirect URI must be 2048 bytes or fewer");
    }
    if raw.trim() != raw || raw.chars().any(char::is_control) {
        return Err(
            "Redirect URI must not start or end with whitespace or contain control characters",
        );
    }
    if !super::authorize::is_safe_redirect_uri(raw) {
        return Err("Redirect URI must use a valid https URL (or http only for localhost, 127.0.0.1, or [::1]) without credentials or fragments");
    }
    Ok(raw.to_string())
}

fn is_valid_rfc_domain(domain: &str) -> bool {
    if domain.is_empty()
        || domain.len() > 253
        || domain.starts_with('.')
        || domain.ends_with('.')
        || !domain.contains('.')
        || domain
            .bytes()
            .any(|b| matches!(b, b'@' | b':' | b'/' | b'\\' | b'?' | b'#' | b'*'))
    {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

fn has_disallowed_list_controls(raw: &str) -> bool {
    raw.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn normalize_allowed_emails(raw: &str) -> Result<String, &'static str> {
    if raw.len() > MAX_ALLOWLIST_BYTES {
        return Err("Allowed emails list exceeds maximum length");
    }
    if has_disallowed_list_controls(raw) {
        return Err("Allowed emails must not contain control characters");
    }
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for item in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|item| !item.is_empty())
    {
        let lower = item.to_ascii_lowercase();
        let Some((local, domain)) = lower.split_once('@') else {
            return Err("Allowed emails must be valid email addresses");
        };
        if local.is_empty()
            || local.len() > 64
            || local.contains('@')
            || local.chars().any(|c| c.is_control() || c.is_whitespace())
            || domain.contains('@')
            || !is_valid_rfc_domain(domain)
        {
            return Err("Allowed emails must be valid email addresses");
        }
        if seen.insert(lower.clone()) {
            normalized.push(lower);
        }
    }
    Ok(normalized.join(", "))
}

fn normalize_allowed_domains(raw: &str) -> Result<String, &'static str> {
    if raw.len() > MAX_ALLOWLIST_BYTES {
        return Err("Allowed domains list exceeds maximum length");
    }
    if has_disallowed_list_controls(raw) {
        return Err("Allowed domains must not contain control characters");
    }
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for item in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|item| !item.is_empty())
    {
        let lower = item.to_ascii_lowercase();
        if !is_valid_rfc_domain(&lower) {
            return Err("Allowed domains must be valid domain names without schemes, paths, or @");
        }
        if seen.insert(lower.clone()) {
            normalized.push(lower);
        }
    }
    Ok(normalized.join(", "))
}

fn google_peer_forbidden() -> Response {
    api_error(
        StatusCode::FORBIDDEN,
        "PEER_FORBIDDEN",
        "Google sign-in configuration is local-only and cannot be changed through a peer link",
    )
}

pub async fn update_google_oauth_config(req: Request) -> Response {
    let Some(actor) = req.extensions().get::<AuthUser>().cloned() else {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Authentication required",
        );
    };
    if let Err(response) = crate::auth::require_admin(&actor) {
        return *response;
    }
    if req.extensions().get::<PeerPrincipal>().is_some() {
        return google_peer_forbidden();
    }
    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
    let ip = extract_client_ip_for_peer(req.headers(), peer_ip);
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let Ok(bytes) = axum::body::to_bytes(req.into_body(), MAX_GOOGLE_CONFIG_BODY_BYTES).await
    else {
        return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid body");
    };
    let Ok(body) = serde_json::from_slice::<UpdateGoogleOAuthRequest>(&bytes) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid JSON payload or unsupported field",
        );
    };

    blocking_response(move || update_google_oauth_config_blocking(actor, ip, ua, body)).await
}

fn update_google_oauth_config_blocking(
    actor: AuthUser,
    ip: String,
    ua: String,
    body: UpdateGoogleOAuthRequest,
) -> Response {
    let client_id = match validate_client_id(&body.client_id) {
        Ok(id) => id,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
    };
    let secret = match validate_client_secret(body.client_secret.as_ref()) {
        Ok(secret) => secret,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
    };
    let redirect_uri = match validate_redirect_uri(&body.redirect_uri) {
        Ok(uri) => uri,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
    };
    let allowed_emails = match normalize_allowed_emails(&body.allowed_emails) {
        Ok(list) => list,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
    };
    let allowed_domains = match normalize_allowed_domains(&body.allowed_domains) {
        Ok(list) => list,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
    };

    let Ok(mut conn) = af_db::get_conn() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Database unavailable",
        );
    };
    let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to start Google sign-in update transaction",
        );
    };

    let secret_updated = match af_db::save_google_oauth_config_in_tx(
        &tx,
        &client_id,
        secret,
        &redirect_uri,
        &allowed_emails,
        &allowed_domains,
    ) {
        Ok(replaced) => replaced,
        Err(SaveGoogleOAuthError::SecretRequired) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "GOOGLE_SECRET_REQUIRED",
                "Google client secret is required when none is saved",
            );
        }
        Err(SaveGoogleOAuthError::Storage(err)) => {
            tracing::warn!(error = %err, "Failed to save Google OAuth configuration");
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Failed to save Google sign-in configuration",
            );
        }
    };

    if tx.commit().is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to commit Google sign-in configuration",
        );
    }
    drop(conn);

    // Record non-secret metadata only; never include `client_secret` in audit logs.
    let mut detail_hasher = Sha256::new();
    detail_hasher.update(allowed_emails.as_bytes());
    detail_hasher.update(b"\n");
    detail_hasher.update(allowed_domains.as_bytes());
    let allowlist_digest = hex::encode(&detail_hasher.finalize()[..6]);
    af_db::record_audit(
        actor.user_id,
        &actor.username,
        "google_oauth_update",
        "oidc_google",
        "google",
        &format!(
            "client_id={client_id}, redirect_uri={redirect_uri}, secret_updated={secret_updated}, allowlist_sha256_prefix={allowlist_digest}"
        ),
        &ip,
        &ua,
    );

    let summary = google_login_summary();
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "googleLogin": summary })),
    )
        .into_response()
}

pub async fn delete_google_oauth_config(req: Request) -> Response {
    let Some(actor) = req.extensions().get::<AuthUser>().cloned() else {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Authentication required",
        );
    };
    if let Err(response) = crate::auth::require_admin(&actor) {
        return *response;
    }
    if req.extensions().get::<PeerPrincipal>().is_some() {
        return google_peer_forbidden();
    }
    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
    let ip = extract_client_ip_for_peer(req.headers(), peer_ip);
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    blocking_response(move || delete_google_oauth_config_blocking(actor, ip, ua)).await
}

fn delete_google_oauth_config_blocking(actor: AuthUser, ip: String, ua: String) -> Response {
    let Ok(mut conn) = af_db::get_conn() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Database unavailable",
        );
    };
    let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to start Google sign-in delete transaction",
        );
    };

    if af_db::clear_google_oauth_config_in_tx(&tx).is_err() || tx.commit().is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to clear Google sign-in configuration",
        );
    }
    drop(conn);

    af_db::record_audit(
        actor.user_id,
        &actor.username,
        "google_oauth_delete",
        "oidc_google",
        "google",
        "",
        &ip,
        &ua,
    );

    let summary = google_login_summary();
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "googleLogin": summary })),
    )
        .into_response()
}
