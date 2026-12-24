//! Bodies of `/admin/users`, `/auth/profile*` and `/admin/audit-log`.
//!
//! See [`crate::api_settings`] for how these types treat other releases.

use crate::api_settings::expose_secret;
use crate::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// An answer that only confirms the change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// An account in `GET /admin/users`, which answers with a plain list of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserRecord {
    pub id: i64,
    pub username: String,
    pub email: String,
    pub avatar_url: String,
    pub role: String,
    /// Signs in with Google.
    pub is_oauth: bool,
    pub totp_enabled: bool,
    /// When the account was made, in UTC. Older servers do not send it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// `PUT /admin/users/{id}/role`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRoleRequest {
    pub role: String,
}

/// `DELETE /admin/users/{id}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeleteUserResponse {
    pub message: String,
    pub cleanup_pending: bool,
    pub pending_cleanup_count: usize,
}

/// `PUT /auth/profile`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProfileRequest {
    pub email: String,
}

/// `PUT /auth/profile/password`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    #[serde(serialize_with = "expose_secret")]
    pub current_password: SecretString,
    #[serde(serialize_with = "expose_secret")]
    pub new_password: SecretString,
}

/// `PUT /auth/profile/avatar`. Either name is accepted; `avatar` wins.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateAvatarRequest {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub avatar: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub avatar_url: String,
}

/// The answer to a password or avatar change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileChangeResponse {
    pub status: String,
    pub message: String,
    /// The stored picture, after one was set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

impl ProfileChangeResponse {
    pub fn success(message: &str) -> Self {
        Self {
            status: "success".into(),
            message: message.into(),
            avatar_url: None,
        }
    }
}

/// One administrator action in the audit log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditEntry {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub action: String,
    pub target_type: String,
    pub target_id: String,
    pub detail: String,
    pub ip_address: String,
    pub user_agent: String,
    pub created_at: String,
    /// Fields recorded by a newer server. The dashboard shows an entry in full,
    /// so they are kept.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `GET /admin/audit-log`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditLogPage {
    pub entries: Vec<AuditEntry>,
    /// How many entries match the filters, on every page.
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_settings::tests::assert_wire_format;
    use serde_json::json;

    #[test]
    fn account_bodies_keep_their_wire_format() {
        assert_wire_format::<MessageResponse>(json!({"message": "Role updated successfully"}));
        assert_wire_format::<Vec<UserRecord>>(json!([{
            "id": 4, "username": "sam", "email": "sam@example.test", "avatar_url": "/a.png",
            "role": "admin", "is_oauth": true, "totp_enabled": true,
            "created_at": "2026-01-01 00:00:00",
        }]));
        assert_wire_format::<DeleteUserResponse>(json!({
            "message": "User deleted", "cleanup_pending": true, "pending_cleanup_count": 2,
        }));
        assert_wire_format::<ProfileChangeResponse>(json!({
            "status": "success", "message": "Avatar removed successfully",
        }));
        assert_wire_format::<ProfileChangeResponse>(json!({
            "status": "success", "message": "Avatar updated successfully", "avatar_url": "/a.png",
        }));
        assert_wire_format::<AuditLogPage>(json!({
            "entries": [{
                "id": 1, "user_id": 2, "username": "sam", "action": "login",
                "target_type": "user", "target_id": "2", "detail": "ok",
                "ip_address": "192.0.2.1", "user_agent": "test",
                "created_at": "2026-01-01 00:00:00",
            }],
            "total": 41, "limit": 50, "offset": 10,
        }));
    }

    #[test]
    fn accounts_survive_older_and_newer_servers() {
        let wire = json!([{
            "id": 4, "username": "sam", "email": "", "avatar_url": "", "role": "auditor",
            "is_oauth": false, "totp_enabled": true, "future": 1,
        }]);
        let users: Vec<UserRecord> = serde_json::from_value(wire).unwrap();
        assert_eq!(users[0].role, "auditor");
        assert_eq!(users[0].created_at, None);
        assert!(serde_json::to_value(&users[0])
            .unwrap()
            .get("created_at")
            .is_none());
    }

    #[test]
    fn audit_entries_keep_fields_from_newer_servers() {
        let wire = json!({
            "id": 1, "user_id": 2, "username": "sam", "action": "login", "target_type": "user",
            "target_id": "2", "detail": "", "ip_address": "192.0.2.1", "user_agent": "test",
            "created_at": "2026-01-01 00:00:00", "severity": "warning",
        });
        let entry: AuditEntry = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&entry).unwrap(), wire);
        assert_eq!(entry.extra["severity"], "warning");
    }

    #[test]
    fn a_password_change_is_sent_but_never_printed() {
        let request = ChangePasswordRequest {
            current_password: "old-secret".into(),
            new_password: "new-secret".into(),
        };
        let rendered = format!("{request:?}");
        assert!(!rendered.contains("-secret"), "{rendered}");
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            json!({"current_password": "old-secret", "new_password": "new-secret"})
        );
        // Both passwords stay required.
        assert!(serde_json::from_value::<ChangePasswordRequest>(
            json!({"new_password": "new-secret"})
        )
        .is_err());
    }

    #[test]
    fn an_avatar_request_sends_only_what_was_set() {
        let request = UpdateAvatarRequest {
            avatar: "data:image/png;base64,AA==".into(),
            avatar_url: String::new(),
        };
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            json!({"avatar": "data:image/png;base64,AA=="})
        );
    }
}
