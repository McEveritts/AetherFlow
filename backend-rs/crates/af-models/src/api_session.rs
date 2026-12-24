//! Bodies for sign-in, sessions, two-factor setup, app consent and health.
//!
//! Types that can hold a password, a token, a one-time code or a redirect that
//! carries an authorization code do not derive `Debug`, so they cannot be logged
//! by accident.

use crate::lenient::{opt_bool, opt_text, text};
use crate::User;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ─────────────────────────────────────────────────────────────────────────────
// Errors and plain messages
// ─────────────────────────────────────────────────────────────────────────────

/// The body of a failed request.
///
/// Most handlers send `code` and `message`. The app-consent endpoints and the
/// CSRF check send a single `error` instead. Every field reads leniently, since
/// this also has to describe errors from proxied apps and other servers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiErrorBody {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "opt_text")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "opt_text")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "opt_text")]
    pub error: Option<String>,
}

impl ApiErrorBody {
    pub fn coded(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
            message: Some(message.into()),
            error: None,
        }
    }

    pub fn error(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }

    /// Reads any JSON value. A body that is not an object describes no error;
    /// derived structs would otherwise accept an array as positional fields.
    pub fn from_value(body: &Value) -> Self {
        if !body.is_object() {
            return Self::default();
        }
        Self::deserialize(body).unwrap_or_default()
    }

    /// The text to show, preferring `message`.
    pub fn text(&self) -> Option<&str> {
        self.message.as_deref().or(self.error.as_deref())
    }
}

/// `{"message": "…"}`, the answer of an action with nothing else to report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageResponse {
    pub message: String,
}

impl MessageResponse {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CsrfToken {
    pub csrf_token: String,
}

/// One-use ticket that opens a live socket. No default: a reply without a
/// ticket cannot open one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsTicket {
    pub ticket: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Setup and sign-in
// ─────────────────────────────────────────────────────────────────────────────

/// `GET /api/v1/public/auth/setup/check`
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SetupStatus {
    pub setup_required: bool,
    pub google_login_available: bool,
}

/// Body of both first-admin setup and local sign-in.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CredentialsRequest {
    pub username: String,
    pub password: String,
    #[serde(alias = "setupToken", skip_serializing_if = "Option::is_none")]
    pub setup_token: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MfaVerifyRequest {
    pub mfa_token: String,
    pub code: String,
}

/// Answer of setup, sign-in and the two-factor step. Which fields are present
/// tells the login page what comes next.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoginResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<User>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires_mfa: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mfa_token: Option<String>,
    /// The account must enrol an authenticator before it can continue. The
    /// login page supports it; the server does not send it today.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires_mfa_setup: Option<bool>,
}

impl LoginResponse {
    pub fn signed_in(user: User) -> Self {
        Self {
            message: Some("Login successful".into()),
            user: Some(user),
            ..Self::default()
        }
    }

    pub fn admin_created(username: impl Into<String>) -> Self {
        Self {
            message: Some("Admin account created".into()),
            username: Some(username.into()),
            ..Self::default()
        }
    }

    pub fn mfa_challenge(mfa_token: impl Into<String>) -> Self {
        Self {
            requires_mfa: Some(true),
            mfa_token: Some(mfa_token.into()),
            ..Self::default()
        }
    }
}

/// `GET /api/v1/public/auth/google/login?format=json`
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GoogleLoginStart {
    pub authorization_url: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Two-factor setup
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeRequest {
    pub code: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Disable2FaRequest {
    pub code: String,
    pub password: String,
}

/// `POST /api/v1/auth/user/2fa/setup`
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TwoFactorSetup {
    pub otpauth_uri: String,
    pub secret: String,
}

/// `POST /api/v1/auth/user/2fa/verify`. The recovery codes are shown once.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TwoFactorEnabled {
    pub message: String,
    pub recovery_codes: Vec<String>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Sessions
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSubject {
    pub id: i64,
    pub username: String,
    pub role: String,
}

/// `POST /api/v1/auth/refresh`
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionRefresh {
    pub status: String,
    pub token: String,
    /// Unix seconds.
    pub expires_at: i64,
    pub user: SessionSubject,
}

/// `GET /api/v1/auth/sessions`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActiveSessionList {
    pub sessions: Vec<ActiveSession>,
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActiveSession {
    /// Shortened session id, enough to revoke the session but not to use it.
    pub jti: String,
    pub ip_address: String,
    pub user_agent: String,
    pub expires_at: String,
    pub last_active: String,
    /// `None` when the server did not say. "Revoke all other sessions" must
    /// then leave the row alone, since it could be the caller's own session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_current: Option<bool>,
}

// ─────────────────────────────────────────────────────────────────────────────
// App consent (the dashboard's own pages, not the OIDC protocol endpoints)
// ─────────────────────────────────────────────────────────────────────────────

/// `POST /api/v1/auth/oidc/consent`. The first three fields are required.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ConsentRequest {
    pub client_id: String,
    pub redirect_uri: String,
    pub response_type: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub nonce: String,
    #[serde(default)]
    pub code_challenge: String,
    #[serde(default)]
    pub code_challenge_method: String,
    #[serde(default)]
    pub approved: bool,
}

/// Where the browser goes after a consent decision. The server sends the same
/// address under both names.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConsentRedirect {
    pub redirect_uri: String,
    pub redirect_url: String,
}

impl ConsentRedirect {
    pub fn to(target: impl Into<String>) -> Self {
        let target = target.into();
        Self {
            redirect_uri: target.clone(),
            redirect_url: target,
        }
    }

    pub fn target(&self) -> Option<&str> {
        [&self.redirect_uri, &self.redirect_url]
            .into_iter()
            .map(String::as_str)
            .find(|target| !target.is_empty())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceGrantStatus {
    Pending,
    Approved,
    Denied,
    #[default]
    #[serde(other)]
    Unknown,
}

/// `POST /api/v1/auth/oidc/device/verify`. The code reads leniently so the
/// handler can answer "user_code is required" for a wrong type too.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceVerifyRequest {
    #[serde(deserialize_with = "text")]
    pub user_code: String,
}

/// The app that is asking for access, as shown before the decision.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceGrant {
    pub status: DeviceGrantStatus,
    pub user_code: String,
    pub scope: String,
    pub client_id: String,
    pub client_name: String,
    pub expires_at: String,
}

/// `POST /api/v1/auth/oidc/device/consent`
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConsentRequest {
    #[serde(deserialize_with = "text")]
    pub user_code: String,
    /// What the user was shown. The server refuses when it no longer matches.
    #[serde(deserialize_with = "text")]
    pub client_id: String,
    #[serde(deserialize_with = "text")]
    pub scope: String,
    /// `None` for a missing or non-boolean value, which the server rejects
    /// instead of treating as a denial.
    #[serde(deserialize_with = "opt_bool")]
    pub approved: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceDecision {
    pub status: DeviceGrantStatus,
    pub client_id: String,
    pub client_name: String,
    pub scope: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Health
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Ok,
    Degraded,
    Unreachable,
    Disabled,
    Ready,
    NotReady,
    Alive,
    #[default]
    #[serde(other)]
    Unknown,
}

impl HealthState {
    pub fn reachable(reachable: bool) -> Self {
        if reachable {
            Self::Ok
        } else {
            Self::Unreachable
        }
    }
}

/// `GET /health`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthReport {
    pub status: HealthState,
    pub uptime: String,
    pub version: String,
    pub database: HealthState,
    pub db_latency_ms: i64,
    pub peer_protocol: i64,
    pub capabilities: Vec<String>,
    /// Always `null` here. Paired servers read the hardware details over their
    /// authenticated tunnel, so the public answer must not carry them.
    pub transcode: Option<Value>,
}

/// `GET /health/live`
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LivenessReport {
    pub status: HealthState,
}

/// `GET /health/ready`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadinessReport {
    pub status: HealthState,
    pub database: HealthState,
    pub runner: HealthState,
    pub redis: HealthState,
    pub uptime: String,
    pub version: String,
}

/// `GET /api/v1/auth/ready`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceReadiness {
    pub service: String,
    pub status: HealthState,
    pub database: HealthState,
    pub runner: HealthState,
}

// ─────────────────────────────────────────────────────────────────────────────
// Live events
// ─────────────────────────────────────────────────────────────────────────────

/// What a socket message other than telemetry asks the shell to do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveEventKind {
    #[serde(rename = "NOTIFICATION")]
    Notification,
    #[serde(
        rename = "package:progress",
        alias = "MARKETPLACE_UPDATE",
        alias = "SYSTEM_HEAL"
    )]
    PackageProgress,
    #[serde(rename = "ACTION_QUEUED")]
    ActionQueued,
    #[serde(
        rename = "MAINTENANCE",
        alias = "MAINTENANCE_MODE",
        alias = "SERVER_RESTART",
        alias = "SYSTEM_RESTART"
    )]
    Maintenance,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveEvent {
    pub kind: LiveEventKind,
    /// Text for the maintenance banner, from `data.message` or `message`.
    pub message: Option<String>,
}

impl<'de> Deserialize<'de> for LiveEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Wire {
            #[serde(rename = "type")]
            kind: LiveEventKind,
            #[serde(deserialize_with = "opt_text")]
            message: Option<String>,
            // Other events put any JSON here, so only an object is looked into.
            data: Value,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            kind: wire.kind,
            message: ApiErrorBody::from_value(&wire.data)
                .message
                .or(wire.message),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::{from_value, json, to_value};

    /// `old` is the literal the handler built with `json!` before this type
    /// existed. The type must write exactly that and read it back unchanged.
    fn assert_wire<T: Serialize + DeserializeOwned>(value: T, old: Value) {
        assert_eq!(to_value(&value).unwrap(), old);
        let read: T = from_value(old.clone()).expect("the old body must decode");
        assert_eq!(to_value(&read).unwrap(), old);
    }

    fn user() -> User {
        User {
            id: 7,
            username: "admin".into(),
            email: "admin@aether.local".into(),
            avatar_url: String::new(),
            role: "admin".into(),
            google_id: "google-subject".into(),
            is_oauth: true,
            totp_enabled: false,
        }
    }

    fn user_json() -> Value {
        json!({
            "id": 7, "username": "admin", "email": "admin@aether.local", "avatar_url": "",
            "role": "admin", "is_oauth": true, "totp_enabled": false,
        })
    }

    #[test]
    fn error_and_message_bodies_keep_their_wire_format() {
        assert_wire(
            ApiErrorBody::coded("FORBIDDEN", "Admin role required"),
            json!({"code":"FORBIDDEN","message":"Admin role required"}),
        );
        assert_wire(
            ApiErrorBody::error("Invalid CSRF token"),
            json!({"error":"Invalid CSRF token"}),
        );
        // An empty message is still sent.
        assert_wire(
            ApiErrorBody::coded("X", ""),
            json!({"code":"X","message":""}),
        );
        assert_wire(
            MessageResponse::new("Logged out"),
            json!({"message":"Logged out"}),
        );
        assert_wire(
            CsrfToken {
                csrf_token: "t".into(),
            },
            json!({"csrf_token":"t"}),
        );
        assert_wire(WsTicket { ticket: "t".into() }, json!({"ticket":"t"}));
        assert!(from_value::<WsTicket>(json!({})).is_err());
    }

    #[test]
    fn error_bodies_read_any_json() {
        let odd = ApiErrorBody::from_value(&json!({"code":403,"message":false,"error":{}}));
        assert_eq!(odd, ApiErrorBody::default());
        let mixed = ApiErrorBody::from_value(&json!({"code":null,"message":"Expired","extra":[1]}));
        assert_eq!(mixed.text(), Some("Expired"));
        assert_eq!(mixed.code, None);
        for body in [json!(null), json!(["CSRF"]), json!("CSRF"), json!(3)] {
            assert_eq!(ApiErrorBody::from_value(&body), ApiErrorBody::default());
        }
        assert_eq!(ApiErrorBody::error("denied").text(), Some("denied"));
    }

    #[test]
    fn sign_in_bodies_keep_their_wire_format() {
        assert_wire(
            SetupStatus {
                setup_required: false,
                google_login_available: true,
            },
            json!({"setupRequired":false,"googleLoginAvailable":true}),
        );
        assert_wire(
            LoginResponse::signed_in(user()),
            json!({"message":"Login successful","user":user_json()}),
        );
        assert_wire(
            LoginResponse::admin_created("admin"),
            json!({"message":"Admin account created","username":"admin"}),
        );
        assert_wire(
            LoginResponse::mfa_challenge("abc"),
            json!({"requires_mfa":true,"mfa_token":"abc"}),
        );
        assert_wire(
            GoogleLoginStart {
                authorization_url: "https://accounts.google.com/".into(),
            },
            json!({"authorizationUrl":"https://accounts.google.com/"}),
        );
        // `GET /auth/session` answers with the user itself.
        assert_wire(user(), user_json());
        assert_eq!(from_value::<User>(json!({})).unwrap(), User::default());
    }

    #[test]
    fn sign_in_requests_match_what_the_login_page_sent() {
        assert_wire(
            CredentialsRequest {
                username: "admin".into(),
                password: "secret".into(),
                setup_token: None,
            },
            json!({"username":"admin","password":"secret"}),
        );
        assert_wire(
            CredentialsRequest {
                username: "admin".into(),
                password: "secret".into(),
                setup_token: Some("boot".into()),
            },
            json!({"username":"admin","password":"secret","setup_token":"boot"}),
        );
        let camel: CredentialsRequest = from_value(json!({"setupToken":"boot"})).unwrap();
        assert_eq!(camel.setup_token.as_deref(), Some("boot"));
        assert_wire(
            MfaVerifyRequest {
                mfa_token: "abc".into(),
                code: "123456".into(),
            },
            json!({"mfa_token":"abc","code":"123456"}),
        );
        assert_wire(
            CodeRequest {
                code: "123456".into(),
            },
            json!({"code":"123456"}),
        );
        assert_wire(
            Disable2FaRequest {
                code: "123456".into(),
                password: "secret".into(),
            },
            json!({"code":"123456","password":"secret"}),
        );
    }

    #[test]
    fn two_factor_and_session_bodies_keep_their_wire_format() {
        assert_wire(
            TwoFactorSetup {
                otpauth_uri: "otpauth://totp/AetherFlow:admin".into(),
                secret: "BASE32".into(),
            },
            json!({"otpauth_uri":"otpauth://totp/AetherFlow:admin","secret":"BASE32"}),
        );
        assert_wire(
            TwoFactorEnabled {
                message: "Two-factor authentication enabled".into(),
                recovery_codes: vec!["AAAAAAA-BBBBBBB".into()],
            },
            json!({"message":"Two-factor authentication enabled","recovery_codes":["AAAAAAA-BBBBBBB"]}),
        );
        assert_wire(
            SessionRefresh {
                status: "success".into(),
                token: "jwt".into(),
                expires_at: 1_799_000_000,
                user: SessionSubject {
                    id: 7,
                    username: "admin".into(),
                    role: "admin".into(),
                },
            },
            json!({
                "status":"success","token":"jwt","expires_at":1_799_000_000_i64,
                "user":{"id":7,"username":"admin","role":"admin"},
            }),
        );
        assert_wire(
            ActiveSessionList {
                sessions: vec![ActiveSession {
                    jti: "1a2b3c4d...".into(),
                    ip_address: "192.0.2.4".into(),
                    user_agent: "Firefox".into(),
                    expires_at: "2027-01-01".into(),
                    last_active: "2026-12-24".into(),
                    is_current: Some(false),
                }],
                count: 1,
            },
            json!({
                "sessions":[{
                    "jti":"1a2b3c4d...","ip_address":"192.0.2.4","user_agent":"Firefox",
                    "expires_at":"2027-01-01","last_active":"2026-12-24","is_current":false,
                }],
                "count":1,
            }),
        );
        let unmarked: ActiveSession = from_value(json!({"jti":"abcd"})).unwrap();
        assert_eq!(unmarked.is_current, None);
    }

    #[test]
    fn consent_bodies_keep_their_wire_format() {
        assert_wire(
            ConsentRequest {
                client_id: "app".into(),
                redirect_uri: "https://app.example/cb".into(),
                response_type: "code".into(),
                scope: "openid".into(),
                approved: true,
                ..ConsentRequest::default()
            },
            json!({
                "client_id":"app","redirect_uri":"https://app.example/cb","response_type":"code",
                "scope":"openid","state":"","nonce":"","code_challenge":"",
                "code_challenge_method":"","approved":true,
            }),
        );
        assert!(from_value::<ConsentRequest>(json!({"client_id":"app"})).is_err());
        assert_wire(
            ConsentRedirect::to("https://app.example/cb?code=1"),
            json!({
                "redirect_uri":"https://app.example/cb?code=1",
                "redirect_url":"https://app.example/cb?code=1",
            }),
        );
        let one_name: ConsentRedirect = from_value(json!({"redirect_url":"/a"})).unwrap();
        assert_eq!(one_name.target(), Some("/a"));
        assert_eq!(ConsentRedirect::default().target(), None);
    }

    #[test]
    fn device_bodies_keep_their_wire_format() {
        assert_wire(
            DeviceVerifyRequest {
                user_code: "BCDF-GHJK".into(),
            },
            json!({"user_code":"BCDF-GHJK"}),
        );
        assert_wire(
            DeviceGrant {
                status: DeviceGrantStatus::Pending,
                user_code: "BCDF-GHJK".into(),
                scope: "openid".into(),
                client_id: "tv".into(),
                client_name: "TV".into(),
                expires_at: "2026-12-24T10:00:00+00:00".into(),
            },
            json!({
                "status":"pending","user_code":"BCDF-GHJK","scope":"openid","client_id":"tv",
                "client_name":"TV","expires_at":"2026-12-24T10:00:00+00:00",
            }),
        );
        assert_wire(
            DeviceConsentRequest {
                user_code: "BCDF-GHJK".into(),
                client_id: "tv".into(),
                scope: "openid".into(),
                approved: Some(false),
            },
            json!({"user_code":"BCDF-GHJK","client_id":"tv","scope":"openid","approved":false}),
        );
        for (status, text) in [
            (DeviceGrantStatus::Approved, "approved"),
            (DeviceGrantStatus::Denied, "denied"),
        ] {
            assert_wire(
                DeviceDecision {
                    status,
                    client_id: "tv".into(),
                    client_name: "TV".into(),
                    scope: "openid".into(),
                },
                json!({"status":text,"client_id":"tv","client_name":"TV","scope":"openid"}),
            );
        }
        let newer: DeviceGrant = from_value(json!({"status":"on_hold"})).unwrap();
        assert_eq!(newer.status, DeviceGrantStatus::Unknown);
    }

    #[test]
    fn device_requests_do_not_read_a_wrong_type_as_a_decision() {
        for approved in [json!("true"), json!(1), json!(null)] {
            let request: DeviceConsentRequest =
                from_value(json!({"user_code":5,"approved":approved})).unwrap();
            assert_eq!(request.approved, None);
            assert_eq!(request.user_code, "");
        }
    }

    #[test]
    fn health_bodies_keep_their_wire_format() {
        assert_wire(
            HealthReport {
                status: HealthState::Ok,
                uptime: "1.0s".into(),
                version: "4.1.0".into(),
                database: HealthState::Ok,
                db_latency_ms: 2,
                peer_protocol: 1,
                capabilities: vec!["links".into()],
                transcode: None,
            },
            json!({
                "status":"ok","uptime":"1.0s","version":"4.1.0","database":"ok",
                "db_latency_ms":2,"peer_protocol":1,"capabilities":["links"],"transcode":null,
            }),
        );
        assert_wire(
            LivenessReport {
                status: HealthState::Alive,
            },
            json!({"status":"alive"}),
        );
        assert_wire(
            ReadinessReport {
                status: HealthState::NotReady,
                database: HealthState::Unreachable,
                runner: HealthState::Disabled,
                redis: HealthState::Disabled,
                uptime: "1.0s".into(),
                version: "4.1.0".into(),
            },
            json!({
                "database":"unreachable","runner":"disabled","redis":"disabled",
                "uptime":"1.0s","status":"not_ready","version":"4.1.0",
            }),
        );
        assert_wire(
            ServiceReadiness {
                service: "aetherflow-api".into(),
                status: HealthState::Ready,
                database: HealthState::Ok,
                runner: HealthState::Ok,
            },
            json!({"service":"aetherflow-api","status":"ready","database":"ok","runner":"ok"}),
        );
        assert_eq!(to_value(HealthState::Degraded).unwrap(), "degraded");
        assert_eq!(
            from_value::<HealthState>(json!("paused")).unwrap(),
            HealthState::Unknown
        );
    }

    #[test]
    fn live_events_read_every_message_the_socket_sends() {
        let kind = |body: Value| from_value::<LiveEvent>(body).unwrap().kind;
        // Built by `broadcast_triggered_notification`.
        assert_eq!(
            kind(json!({"type":"NOTIFICATION","data":{"id":1,"title":"Disk","message":"90%"}})),
            LiveEventKind::Notification
        );
        assert_eq!(
            kind(json!({"type":"package:progress","package_id":"sonarr","progress":40,"line":"x"})),
            LiveEventKind::PackageProgress
        );
        assert_eq!(
            kind(json!({"type":"MARKETPLACE_UPDATE"})),
            LiveEventKind::PackageProgress
        );
        assert_eq!(
            kind(json!({"type":"ACTION_QUEUED","data":[1]})),
            LiveEventKind::ActionQueued
        );
        assert_eq!(
            kind(json!({"type":"NEW_IN_V9","data":7})),
            LiveEventKind::Other
        );

        let banner = |body: Value| from_value::<LiveEvent>(body).unwrap().message;
        assert_eq!(
            banner(json!({"type":"MAINTENANCE","message":"top","data":{"message":"inner"}}))
                .as_deref(),
            Some("inner")
        );
        assert_eq!(
            banner(json!({"type":"SERVER_RESTART","message":"top","data":null})).as_deref(),
            Some("top")
        );
        assert_eq!(banner(json!({"type":"MAINTENANCE_MODE","message":5})), None);
    }
}
