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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_rows_report_the_most_actionable_state() {
        let entry =
            |installed: bool, auth: &str| json!({"installed":installed,"auth":{"state":auth}});
        assert_eq!(
            cli_badge(false, &entry(true, "logged_in"), false).0,
            "FlowAISettings.statusOff"
        );
        assert_eq!(
            cli_badge(true, &Value::Null, true).0,
            "FlowAISettings.statusChecking"
        );
        assert_eq!(
            cli_badge(true, &Value::Null, false).0,
            "FlowAISettings.statusUnknown"
        );
        assert_eq!(
            cli_badge(true, &entry(false, "unknown"), false),
            ("FlowAISettings.statusNotInstalled", "danger")
        );
        assert_eq!(
            cli_badge(true, &entry(true, "logged_out"), false),
            ("FlowAISettings.statusSignedOut", "warning")
        );
        assert_eq!(
            cli_badge(true, &entry(true, "logged_in"), false),
            ("FlowAISettings.statusReady", "success")
        );
        assert_eq!(
            cli_badge(true, &entry(true, "unknown"), false).0,
            "FlowAISettings.statusSignInUnknown"
        );
    }

    #[test]
    fn local_rows_report_reachability_only_for_the_saved_endpoint() {
        let down = json!({"configured":true,"reachable":false});
        assert_eq!(
            local_badge("http://x", true, true, &down).0,
            "FlowAISettings.statusUnsaved"
        );
        assert_eq!(
            local_badge("http://x", false, true, &down).0,
            "FlowAISettings.statusUnreachable"
        );
        assert_eq!(
            local_badge("http://x", false, false, &Value::Null).0,
            "FlowAISettings.statusConfigured"
        );
        assert_eq!(
            local_badge("", false, false, &json!({"reachable":false})).0,
            "FlowAISettings.keyNotConfigured"
        );
        assert_eq!(
            local_badge("", false, false, &json!({"reachable":true})).0,
            "FlowAISettings.statusReachable"
        );
        let status = json!({"providers":[{"id":"ollama","reachable":true}]});
        assert_eq!(status_entry(&status, "ollama")["reachable"], true);
        assert!(status_entry(&status, "lm-studio").is_null());
        assert!(status_entry(&Value::Null, "ollama").is_null());
    }
}
