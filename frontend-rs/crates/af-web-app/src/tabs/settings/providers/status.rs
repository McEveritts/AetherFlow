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

/// One provider's entry in the status answer.
pub(super) fn status_entry<'a>(
    status: Option<&'a AiProvidersStatus>,
    provider: &str,
) -> Option<&'a AiProviderStatus> {
    status?
        .providers
        .iter()
        .find(|entry| entry.id() == Some(provider))
}

/// `(translation key, badge tone)` for a CLI row. `enabled` is the draft switch.
pub(super) fn cli_badge(
    enabled: bool,
    entry: Option<&CliProviderStatus>,
    checking: bool,
) -> (&'static str, &'static str) {
    if !enabled {
        return ("FlowAISettings.statusOff", "");
    }
    let installed = entry.and_then(|entry| Some((entry.installed?, entry.auth.state)));
    match installed {
        None if checking => ("FlowAISettings.statusChecking", ""),
        None => ("FlowAISettings.statusUnknown", ""),
        Some((false, _)) => ("FlowAISettings.statusNotInstalled", "danger"),
        Some((true, CliAuthState::LoggedIn)) => ("FlowAISettings.statusReady", "success"),
        Some((true, CliAuthState::LoggedOut)) => ("FlowAISettings.statusSignedOut", "warning"),
        Some((true, CliAuthState::Unknown)) => ("FlowAISettings.statusSignInUnknown", "warning"),
    }
}

pub(super) fn sign_in_key(state: CliAuthState) -> &'static str {
    match state {
        CliAuthState::LoggedIn => "FlowAISettings.signedIn",
        CliAuthState::LoggedOut => "FlowAISettings.statusSignedOut",
        CliAuthState::Unknown => "FlowAISettings.statusSignInUnknown",
    }
}

/// `(translation key, badge tone)` for a local runtime row. `dirty` means the
/// endpoint on the page differs from the saved one the server probed.
pub(super) fn local_badge(
    endpoint: &str,
    dirty: bool,
    configured: bool,
    entry: Option<&LocalProviderStatus>,
) -> (&'static str, &'static str) {
    if dirty {
        return ("FlowAISettings.statusUnsaved", "warning");
    }
    match entry.and_then(|entry| entry.reachable) {
        Some(true) => ("FlowAISettings.statusReachable", "success"),
        Some(false)
            if configured
                || !endpoint.is_empty()
                || entry.is_some_and(|entry| entry.configured == Some(true)) =>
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

#[cfg(test)]
mod tests {
    use super::*;

    fn status(value: Value) -> AiProvidersStatus {
        serde_json::from_value(value).expect("a status answer decodes")
    }

    #[test]
    fn a_missing_answer_is_unknown_never_not_installed() {
        let status = status(json!({"providers": [
            {"kind": "cli", "id": "codex-cli"},
            {"kind": "cli", "id": "claude-cli", "installed": true, "auth": {"state": "logged_in"}},
            {"kind": "cli", "id": "gemini-acp", "installed": true, "auth": {"state": "expired"}},
            {"kind": "hosted", "id": "new-kind"},
        ]}));
        let badge = |provider: &str, checking| {
            let entry = match status_entry(Some(&status), provider) {
                Some(AiProviderStatus::Cli(entry)) => Some(entry),
                _ => None,
            };
            cli_badge(true, entry, checking).0
        };
        assert_eq!(badge("codex-cli", false), "FlowAISettings.statusUnknown");
        assert_eq!(badge("codex-cli", true), "FlowAISettings.statusChecking");
        assert_eq!(badge("claude-cli", false), "FlowAISettings.statusReady");
        assert_eq!(
            badge("gemini-acp", false),
            "FlowAISettings.statusSignInUnknown"
        );
        assert_eq!(cli_badge(false, None, true).0, "FlowAISettings.statusOff");
        assert!(status_entry(Some(&status), "new-kind").is_none());
        assert!(status_entry(None, "claude-cli").is_none());
    }

    #[test]
    fn a_local_runtime_is_unreachable_only_when_the_server_says_so() {
        let entry = |reachable: Option<bool>| LocalProviderStatus {
            id: "ollama".into(),
            configured: Some(true),
            source: AiProviderSource::Endpoint,
            endpoint: None,
            reachable,
        };
        let badge = |reachable| local_badge("", false, false, Some(&entry(reachable))).0;
        assert_eq!(badge(Some(true)), "FlowAISettings.statusReachable");
        assert_eq!(badge(Some(false)), "FlowAISettings.statusUnreachable");
        assert_eq!(badge(None), "FlowAISettings.keyNotConfigured");
        assert_eq!(
            local_badge("http://127.0.0.1:1", false, false, None).0,
            "FlowAISettings.statusConfigured"
        );
    }
}
