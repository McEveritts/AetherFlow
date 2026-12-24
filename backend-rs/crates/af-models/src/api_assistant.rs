//! JSON bodies of FlowAI chat, media metadata enrichment and the bandwidth
//! advisor. `af-api` serializes these types and the dashboard deserializes
//! them. Provider and model types are in [`crate::ai_models`].
//!
//! Chat and support answer with one JSON body. There is no streamed reply.
//!
//! "Always sent" below means "sent by every release since 4.0.0", the oldest
//! that can be a managed peer.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// A string, or `None` for any other JSON type. The chat and provider-test
/// endpoints have always treated a field of the wrong type as an absent one.
pub(crate) fn string_or_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(text) => Some(text),
        _ => None,
    })
}

fn string_or_blank<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    string_or_none(deserializer).map(Option::unwrap_or_default)
}

fn bool_or_false<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(deserializer)?.as_bool().unwrap_or(false))
}

fn integer_or_zero<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    Ok(Value::deserialize(deserializer)?.as_i64().unwrap_or(0))
}

// ─────────────────────────────────────────────────────────────────────────────
// Chat
// ─────────────────────────────────────────────────────────────────────────────

/// One earlier turn of a conversation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessage {
    /// `user` or `assistant`. The server drops turns with any other role.
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub text: String,
}

/// `POST /auth/ai/chat`, and `POST /auth/ai/support` with the diagnostic fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AiChatRequest {
    #[serde(default, deserialize_with = "string_or_blank")]
    pub message: String,
    /// Older turns, oldest first. A history the server cannot read is ignored.
    #[serde(default, deserialize_with = "history_or_empty")]
    pub history: Vec<ChatMessage>,
    /// Blank uses the server's default model.
    #[serde(default, deserialize_with = "string_or_blank")]
    pub model: String,
    /// Blank uses the server's default provider.
    #[serde(default, deserialize_with = "string_or_blank")]
    pub provider: String,
    /// Support only: `logs`, `metrics` or `full` (the default).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "string_or_none"
    )]
    pub context_mode: Option<String>,
    /// Support only: what the page shows, quoted to the model as text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_snapshot: Option<Value>,
    /// Support only: log lines as one string, or as an array of strings or
    /// objects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_logs: Option<Value>,
}

fn history_or_empty<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ChatMessage>, D::Error> {
    let raw = Value::deserialize(deserializer)?;
    Ok(Vec::<ChatMessage>::deserialize(raw).unwrap_or_default())
}

/// The answer to a chat or support message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiChatReply {
    /// Always sent. A reply without text must fail to decode, not look like a
    /// silent assistant.
    pub reply: String,
    /// Absent when nothing was queued for approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_action: Option<ProposedAction>,
}

/// A service action FlowAI queued in the Approval Inbox. It is approved there,
/// from its `PendingAction` record and never from this summary.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProposedAction {
    #[serde(rename = "type", default)]
    pub action_type: String,
    /// The id of the inbox record. `0` when the server did not send one.
    #[serde(default)]
    pub action_id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub danger_level: String,
    #[serde(default)]
    pub impact: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Media metadata enrichment
// ─────────────────────────────────────────────────────────────────────────────

/// One media file and what is known about it. `GET /admin/ai/metadata/results`
/// answers with a bare array of these.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaMetadataRecord {
    pub id: i64,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub title: String,
    /// Text, because a file name may hold no year.
    #[serde(default)]
    pub year: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub quality: String,
    /// A JSON array of language codes, encoded as a string.
    #[serde(default)]
    pub subtitles_json: String,
    #[serde(default)]
    pub enriched_at: String,
}

/// `POST /admin/ai/metadata/scan`
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetadataScanRequest {
    #[serde(default, deserialize_with = "string_or_blank")]
    pub path: String,
    /// Where to continue a partial scan. Absent continues automatically.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "string_or_none"
    )]
    pub cursor: Option<String>,
    /// Start from the first file again.
    #[serde(
        default,
        skip_serializing_if = "crate::is_false",
        deserialize_with = "bool_or_false"
    )]
    pub reset: bool,
}

/// The state of a metadata scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MetadataScanState {
    Scanning,
    Completed,
    /// The scan stopped at its file limit; scan again to continue.
    Partial,
    Error,
    /// A state this build does not know.
    #[serde(other)]
    Unknown,
}

/// The answer to a started metadata scan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetadataScanStarted {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub path: String,
    /// Media files in this batch.
    #[serde(default)]
    pub total: Option<u64>,
    pub status: MetadataScanState,
    #[serde(default)]
    pub partial: Option<bool>,
    #[serde(default)]
    pub truncated: Option<bool>,
    /// `null` when the scan covered every file.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// `GET /admin/ai/metadata/status`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetadataScanStatus {
    pub scanning: bool,
    pub status: MetadataScanState,
    #[serde(default)]
    pub partial: Option<bool>,
    #[serde(default)]
    pub truncated: Option<bool>,
    /// `null` when the last scan covered every file.
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// 0 to 100.
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub done: Option<u64>,
    #[serde(default)]
    pub processed: Option<u64>,
    /// The records of the last batch.
    #[serde(default)]
    pub results: Vec<MediaMetadataRecord>,
    /// Blank when the last scan did not fail.
    #[serde(default)]
    pub error: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Bandwidth advisor
// ─────────────────────────────────────────────────────────────────────────────

/// `POST /admin/ai/bandwidth/analyze`: recommended torrent client limits.
///
/// Every `*_kbps` field of the advisor is KiB/s, whatever its name says.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BandwidthRecommendation {
    pub recommended_upload_kbps: i64,
    pub recommended_download_kbps: i64,
    #[serde(default)]
    pub reasoning: String,
    /// 0 to 1. Absent when an AI provider answered without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// `healthy`, `congested` or `underutilized`.
    #[serde(default)]
    pub swarm_health: String,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

/// `503` from the bandwidth advisor. Unlike the API's other errors it carries
/// neither `code` nor `message`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BandwidthUnavailable {
    #[serde(default)]
    pub error: String,
}

/// `POST /admin/ai/bandwidth/apply`
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApplyBandwidthRequest {
    /// `0` removes the limit.
    #[serde(default, deserialize_with = "integer_or_zero")]
    pub upload_kbps: i64,
    /// `0` removes the limit.
    #[serde(default, deserialize_with = "integer_or_zero")]
    pub download_kbps: i64,
    /// `auto` (the default), `transmission`, `qbittorrent` or `deluge`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "string_or_none"
    )]
    pub client: Option<String>,
}

/// The torrent client that took the new limits.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BandwidthApplied {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub client: String,
    /// The same as `client`.
    #[serde(default)]
    pub applied_client: String,
    #[serde(default)]
    pub upload_kbps: Option<i64>,
    #[serde(default)]
    pub download_kbps: Option<i64>,
    /// The same as `upload_kbps`.
    #[serde(default)]
    pub upload_limit_kbps: Option<i64>,
    /// The same as `download_kbps`.
    #[serde(default)]
    pub download_limit_kbps: Option<i64>,
    /// The client's own answer, unparsed.
    #[serde(default)]
    pub rpc_response: String,
}

/// The error of an apply that may have changed a torrent client. An apply that
/// certainly changed nothing answers with a plain `{code, message}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BandwidthApplyError {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub outcome_unknown: bool,
    #[serde(default)]
    pub partial_apply: bool,
    /// `null` when no rollback was tried.
    #[serde(default)]
    pub rollback_verified: Option<bool>,
}

#[cfg(test)]
mod tests;
