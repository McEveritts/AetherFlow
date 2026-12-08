//! `GET /api/v1/admin/ai/providers/status`, and the badge each provider row shows.
use super::*;

pub(super) fn cli_enabled_field(provider: &str) -> Option<&'static str> {
    match provider {
        PROVIDER_CLAUDE_CLI => Some("claudeCliEnabled"),
        PROVIDER_CODEX_CLI => Some("codexCliEnabled"),
        PROVIDER_GEMINI_ACP => Some("geminiAcpEnabled"),
        _ => None,
    }
}

/// One provider's entry in the status payload (null when absent).
pub(super) fn status_entry(status: &Value, provider: &str) -> Value {
    status["providers"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == provider))
        .cloned()
        .unwrap_or(Value::Null)
}

/// `(translation key, badge tone)` for a CLI row. `enabled` is the draft switch.
pub(super) fn cli_badge(
    enabled: bool,
    entry: &Value,
    checking: bool,
) -> (&'static str, &'static str) {
    if !enabled {
        return ("FlowAISettings.statusOff", "");
    }
    match entry["installed"].as_bool() {
        None if checking => ("FlowAISettings.statusChecking", ""),
        None => ("FlowAISettings.statusUnknown", ""),
        Some(false) => ("FlowAISettings.statusNotInstalled", "danger"),
        Some(true) => match entry["auth"]["state"].as_str() {
            Some("logged_in") => ("FlowAISettings.statusReady", "success"),
            Some("logged_out") => ("FlowAISettings.statusSignedOut", "warning"),
            _ => ("FlowAISettings.statusSignInUnknown", "warning"),
        },
    }
}

pub(super) fn sign_in_key(entry: &Value) -> &'static str {
    match entry["auth"]["state"].as_str() {
        Some("logged_in") => "FlowAISettings.signedIn",
        Some("logged_out") => "FlowAISettings.statusSignedOut",
        _ => "FlowAISettings.statusSignInUnknown",
    }
}

/// `(translation key, badge tone)` for a local runtime row. `dirty` means the
/// endpoint on the page differs from the saved one the server probed.
pub(super) fn local_badge(
    endpoint: &str,
    dirty: bool,
    configured: bool,
    entry: &Value,
) -> (&'static str, &'static str) {
    if dirty {
        return ("FlowAISettings.statusUnsaved", "warning");
    }
    match entry["reachable"].as_bool() {
        Some(true) => ("FlowAISettings.statusReachable", "success"),
        Some(false)
            if configured
                || !endpoint.is_empty()
                || entry["configured"].as_bool() == Some(true) =>
        {
            ("FlowAISettings.statusUnreachable", "warning")
        }
        _ if configured || !endpoint.is_empty() => ("FlowAISettings.statusConfigured", "success"),
        _ => ("FlowAISettings.keyNotConfigured", ""),
    }
}

/// Maps a `(label_key, legacy_tone)` pair from `Panel::badge` to a UI v2 chip
/// `data-tone`. `Not installed` is only reported for a provider that is switched
/// on, so it needs a person: amber.
pub(super) fn v2_chip_tone(label_key: &str, legacy_tone: &str) -> Option<&'static str> {
    if label_key == "FlowAISettings.statusNotInstalled" {
        return Some("warn");
    }
    match legacy_tone {
        "success" => Some("ok"),
        "warning" => Some("warn"),
        "danger" => Some("bad"),
        "accent" => Some("accent"),
        _ => None,
    }
}

/// Whether the provider's v2 status chip shows a live green status dot.
pub(super) fn chip_has_dot(label_key: &str) -> bool {
    matches!(
        label_key,
        "FlowAISettings.statusReady"
            | "FlowAISettings.statusReachable"
            | "FlowAISettings.statusAvailable"
    )
}
