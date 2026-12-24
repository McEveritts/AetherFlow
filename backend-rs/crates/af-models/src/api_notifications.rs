//! JSON bodies of the approval inbox (`/admin/actions/*`), the notification
//! endpoints and recovery-code regeneration. `af-api` serializes these types
//! and the dashboard deserializes them.
//!
//! The dashboard also reads other AetherFlow servers through
//! `/api/v1/peers/{id}/*`. The oldest release that can be a peer is 4.0.0, so
//! "always sent" below means "sent by every release since 4.0.0". A number or
//! switch that may be missing is an `Option`, so it is never shown as `0` or
//! "off".
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

// ─────────────────────────────────────────────────────────────────────────────
// Approval inbox
// ─────────────────────────────────────────────────────────────────────────────

/// A server action waiting for, or resolved by, an administrator.
///
/// The seven plain fields are always sent and have no default: an approval
/// request that lacks one of them must fail to decode instead of being shown
/// with a blank in its place.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingAction {
    pub id: i64,
    pub classification: String,
    pub source: String,
    pub action: String,
    pub reason: String,
    pub status: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub resolved_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub resolved_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub execution_log: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub job_unit: Option<String>,
    /// Fields this build does not know, sent by a newer server. They are shown
    /// to the administrator before a decision. Always empty when serializing a
    /// local record.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// How risky a [`PendingAction`] is, read from its `classification`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionRisk {
    Low,
    Medium,
    High,
    Critical,
    /// A classification this build does not know.
    Unknown,
}

/// Why a decoded [`PendingAction`] still must not be approved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalBlock {
    /// The record names no action to run.
    MissingAction,
    /// The risk classification is empty or unknown to this build.
    UnknownRisk,
}

impl PendingAction {
    pub fn risk(&self) -> ActionRisk {
        match self.classification.trim().to_ascii_lowercase().as_str() {
            "safe" | "low" => ActionRisk::Low,
            "warn" | "warning" | "medium" => ActionRisk::Medium,
            "high" => ActionRisk::High,
            "critical" => ActionRisk::Critical,
            _ => ActionRisk::Unknown,
        }
    }

    /// `None` when an administrator can see everything needed to approve.
    pub fn approval_block(&self) -> Option<ApprovalBlock> {
        if self.action.trim().is_empty() {
            Some(ApprovalBlock::MissingAction)
        } else if self.risk() == ActionRisk::Unknown {
            Some(ApprovalBlock::UnknownRisk)
        } else {
            None
        }
    }
}

/// One entry of [`PendingActionsPage`].
// Unreadable entries are rare, so boxing the common variant would save nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum ApprovalEntry {
    Request(PendingAction),
    /// An entry this build cannot fully read. It is listed as unreadable, never
    /// filled in with defaults, and cannot be approved.
    Unreadable(UnreadableAction),
}

/// The original JSON of an approval entry that did not decode, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct UnreadableAction {
    pub raw: Value,
    pub error: String,
}

impl ApprovalEntry {
    pub fn request(&self) -> Option<&PendingAction> {
        match self {
            Self::Request(action) => Some(action),
            Self::Unreadable(_) => None,
        }
    }

    pub fn into_request(self) -> Option<PendingAction> {
        match self {
            Self::Request(action) => Some(action),
            Self::Unreadable(_) => None,
        }
    }
}

impl From<PendingAction> for ApprovalEntry {
    fn from(action: PendingAction) -> Self {
        Self::Request(action)
    }
}

impl Serialize for ApprovalEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Request(action) => action.serialize(serializer),
            Self::Unreadable(entry) => entry.raw.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ApprovalEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        Ok(match PendingAction::deserialize(&raw) {
            Ok(action) => Self::Request(action),
            Err(error) => Self::Unreadable(UnreadableAction {
                error: error.to_string(),
                raw,
            }),
        })
    }
}

/// `GET /admin/actions/pending`
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PendingActionsPage {
    pub actions: Vec<ApprovalEntry>,
    /// The status filter the server applied.
    #[serde(default)]
    pub filter: Option<String>,
    /// Entries in this page.
    #[serde(default)]
    pub count: Option<u64>,
    /// Entries matching the filter on all pages.
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub offset: Option<u64>,
}

impl PendingActionsPage {
    /// Entries matching the filter, or the entries received when the server
    /// does not say how many match.
    pub fn matching(&self) -> u64 {
        self.total
            .or(self.count)
            .unwrap_or(self.actions.len() as u64)
    }
}

/// `POST /admin/actions/{id}/approve` and `/reject`, when the decision was
/// carried out or queued.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ActionDecision {
    /// `executed`, `queued` or `rejected`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub message: String,
    /// The receipt of a queued restart.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub job_unit: Option<String>,
    pub action: PendingAction,
}

/// `409` from `/approve`: somebody already decided this action.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ActionAlreadyResolved {
    pub code: String,
    pub message: String,
    pub status: String,
    /// `null` when the action has no restart receipt.
    #[serde(default)]
    pub job_unit: Option<String>,
    pub action: PendingAction,
}

/// `503` from `/approve`: a restart was started, but its receipt is missing or
/// could not be saved.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ActionReceiptError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub job_unit: Option<String>,
    pub action: PendingAction,
}

// ─────────────────────────────────────────────────────────────────────────────
// Notifications
// ─────────────────────────────────────────────────────────────────────────────

/// One notification shown to a user.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Notification {
    pub id: i64,
    /// Absent for a notification addressed to everyone.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub user_id: Option<i64>,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub message: String,
    /// `None` when the server did not say.
    #[serde(default)]
    pub read: Option<bool>,
    #[serde(default)]
    pub created_at: String,
}

/// `GET /auth/notifications`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationsPage {
    pub notifications: Vec<Notification>,
    #[serde(default)]
    pub unread_count: Option<i64>,
}

/// The WebSocket message sent when an alert rule fires.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationEvent {
    /// Always [`NotificationEvent::KIND`].
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Notification,
}

impl NotificationEvent {
    pub const KIND: &'static str = "NOTIFICATION";

    pub fn new(notification: Notification) -> Self {
        Self {
            kind: Self::KIND.to_string(),
            data: notification,
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Alert rules
// ─────────────────────────────────────────────────────────────────────────────

/// A condition that raises a notification.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationRule {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    /// `disk_usage`, `cpu_usage`, `memory_usage` or `service_down`; a newer
    /// server may send others.
    #[serde(default)]
    pub condition_type: String,
    /// A percentage, or a service name for `service_down`.
    #[serde(default)]
    pub condition_value: String,
    /// `info`, `warning` or `critical`; a newer server may send others.
    #[serde(default)]
    pub level: String,
    /// `None` when the server did not say.
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub created_at: String,
}

/// `GET /admin/notifications/rules`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationRulesList {
    pub rules: Vec<NotificationRule>,
}

/// `POST /admin/notifications/rules`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateNotificationRuleRequest {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub condition_type: String,
    #[serde(default)]
    pub condition_value: String,
    #[serde(default = "default_rule_level")]
    pub level: String,
}

fn default_rule_level() -> String {
    "warning".into()
}

/// `PUT /admin/notifications/rules/{id}`. An omitted field keeps its value.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateNotificationRuleRequest {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub condition_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub condition_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub enabled: Option<bool>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Delivery channels
// ─────────────────────────────────────────────────────────────────────────────

/// Provider settings of a delivery channel. They differ per provider and hold
/// webhook URLs, bot tokens and custom headers, so `Debug` prints none of them.
/// Responses carry a mask in place of each secret.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ChannelConfig(pub Value);

impl fmt::Debug for ChannelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChannelConfig([redacted])")
    }
}

/// Where notifications are sent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationChannel {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    /// `discord`, `slack`, `gotify`, `webhook`, `email`, `telegram` or
    /// `custom`; a newer server may send others.
    #[serde(rename = "type", default)]
    pub channel_type: String,
    #[serde(default)]
    pub config: ChannelConfig,
    /// `None` when the server did not say.
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub created_at: String,
    /// Messages queued for this channel and not yet delivered.
    #[serde(default)]
    pub pending_deliveries: Option<i64>,
    /// `null` when nothing was sent yet.
    #[serde(default)]
    pub last_delivery: Option<ChannelDelivery>,
}

/// The most recent delivery attempt of a channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelDelivery {
    pub id: i64,
    /// `null` for a delivery that belongs to no stored notification.
    #[serde(default)]
    pub notification_id: Option<i64>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub attempts: Option<i32>,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub completed_at: String,
}

/// `GET /admin/notifications/channels`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationChannelsList {
    pub channels: Vec<NotificationChannel>,
}

/// `POST /admin/notifications/channels`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateNotificationChannelRequest {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub channel_type: String,
    #[serde(default)]
    pub config: ChannelConfig,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

// ─────────────────────────────────────────────────────────────────────────────
// Acknowledgements
// ─────────────────────────────────────────────────────────────────────────────

/// A completed change with nothing to return but a sentence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationAck {
    #[serde(default)]
    pub message: String,
}

impl NotificationAck {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// `201` from creating a rule or a channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationCreated {
    #[serde(default)]
    pub message: String,
    /// Always sent. Optional so that a client can still say the create
    /// succeeded when it cannot read which record it made.
    #[serde(default)]
    pub id: Option<i64>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Two-factor recovery codes
// ─────────────────────────────────────────────────────────────────────────────

/// `POST /auth/user/2fa/recovery/regenerate`
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegenerateRecoveryCodesRequest {
    /// A current TOTP code or an unused recovery code.
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub password: String,
}

impl fmt::Debug for RegenerateRecoveryCodesRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RegenerateRecoveryCodesRequest([redacted])")
    }
}

/// The new recovery codes, shown once.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegenerateRecoveryCodesResponse {
    #[serde(default)]
    pub message: String,
    pub recovery_codes: Vec<String>,
}

impl fmt::Debug for RegenerateRecoveryCodesResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegenerateRecoveryCodesResponse")
            .field("message", &self.message)
            .field("recovery_codes", &"[redacted]")
            .finish()
    }
}

#[cfg(test)]
mod tests;
