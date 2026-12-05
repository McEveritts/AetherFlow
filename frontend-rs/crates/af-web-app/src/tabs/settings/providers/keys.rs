//! Truthful API key state, and the Anthropic endpoint / stored key guard.
use super::*;
use url::Url;

pub(super) const DEFAULT_ANTHROPIC_ENDPOINT: &str = "https://api.anthropic.com";

/// The settings field holding a cloud provider's API key.
pub(super) fn key_field(provider: &str) -> Option<&'static str> {
    match provider {
        PROVIDER_GEMINI => Some("geminiApiKey"),
        PROVIDER_OPENAI => Some("openaiApiKey"),
        PROVIDER_ANTHROPIC => Some("anthropicApiKey"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum KeyStatus {
    /// Stored on the server; the last four characters when the server sent them.
    Saved(Option<String>),
    /// Supplied by an environment variable; nothing is stored.
    Environment,
    /// Typed on this page and not saved.
    NewUnsaved,
    /// A stored key that the next save removes.
    ClearOnSave,
    NotConfigured,
}

impl KeyStatus {
    /// Whether a request made now would have a key to use.
    pub(super) fn usable(&self) -> bool {
        matches!(self, Self::Saved(_) | Self::Environment | Self::NewUnsaved)
    }

    /// `(translation key, badge tone)` for the provider row.
    pub(super) fn badge(&self) -> (&'static str, &'static str) {
        match self {
            Self::Saved(_) => ("FlowAISettings.statusConfigured", "success"),
            Self::Environment => ("FlowAISettings.keyEnvironment", "success"),
            Self::NewUnsaved => ("FlowAISettings.statusUnsaved", "warning"),
            Self::ClearOnSave => ("FlowAISettings.statusClearing", "warning"),
            Self::NotConfigured => ("FlowAISettings.keyNotConfigured", ""),
        }
    }

    /// UI v2 chip tone (`data-tone`) for a cloud provider row.
    /// `None` renders the neutral fill chip.
    pub(super) fn chip_tone(&self) -> Option<&'static str> {
        match self {
            Self::Saved(_) => Some("ok"),
            Self::Environment => Some("accent"),
            Self::NewUnsaved | Self::ClearOnSave => Some("warn"),
            Self::NotConfigured => None,
        }
    }

    pub(super) fn describe(&self, context: crate::state::AppContext) -> String {
        match self {
            Self::Saved(Some(last4)) => tt_with(
                context,
                "FlowAISettings.keySavedSuffix",
                &[("last4", last4)],
            ),
            Self::Saved(None) => tt(context, "FlowAISettings.keySaved"),
            Self::Environment => tt(context, "FlowAISettings.keyEnvironment"),
            Self::NewUnsaved => tt(context, "FlowAISettings.keyUnsaved"),
            Self::ClearOnSave => tt(context, "FlowAISettings.keyClearing"),
            Self::NotConfigured => tt(context, "FlowAISettings.keyNotConfigured"),
        }
    }
}

pub(super) fn is_masked_or_encrypted_key(value: &str) -> bool {
    value.starts_with("****") || value.starts_with("enc:v1:")
}

/// The last four characters from a server mask of the form `****1234`. Anything
/// else (a bare mask, an encrypted blob, a raw value) yields nothing.
pub(super) fn mask_suffix(value: &str) -> Option<String> {
    let suffix = value.strip_prefix("****")?;
    (!suffix.is_empty() && suffix.chars().count() <= 4 && !suffix.contains('*'))
        .then(|| suffix.to_string())
}

/// The state of one key field. `server` is the unmodified
/// `/api/v1/auth/settings` payload (or null) and `environment` says whether the
/// server reports a key it holds outside the stored settings.
pub(super) fn key_status(
    baseline: &Value,
    current: &Value,
    server: &Value,
    field: &str,
    environment: bool,
) -> KeyStatus {
    let stored = text(baseline, field);
    let value = text(current, field);
    if stored.is_empty() {
        return if value.is_empty() {
            if environment {
                KeyStatus::Environment
            } else {
                KeyStatus::NotConfigured
            }
        } else if is_masked_or_encrypted_key(&value) {
            KeyStatus::Saved(mask_suffix(&value))
        } else {
            KeyStatus::NewUnsaved
        };
    }
    if value.is_empty() {
        KeyStatus::ClearOnSave
    } else if value == stored || is_masked_or_encrypted_key(&value) {
        KeyStatus::Saved(mask_suffix(&text(server, field)).or_else(|| mask_suffix(&stored)))
    } else {
        KeyStatus::NewUnsaved
    }
}

fn endpoint_url(raw: &str) -> Option<Url> {
    Url::parse(raw.trim()).ok()
}

pub(super) fn is_loopback_endpoint(raw: &str) -> bool {
    let Some(url) = endpoint_url(raw) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback())
        }
        None => false,
    }
}

/// Whether the environment supplies a cloud key. `source` is the provider status
/// endpoint's answer; without it the settings capability list is used, where a
/// loopback Anthropic endpoint counts as configured without any key.
pub(super) fn environment_supplied(
    provider: &str,
    source: Option<&str>,
    configured: &Value,
    anthropic_endpoint: &str,
) -> bool {
    if let Some(source) = source {
        return source == "env";
    }
    configured
        .as_array()
        .is_some_and(|ids| ids.iter().any(|id| id == provider))
        && !(provider == PROVIDER_ANTHROPIC && is_loopback_endpoint(anthropic_endpoint))
}

fn endpoint_origin(raw: &str) -> Option<(String, String, u16)> {
    let raw = raw.trim();
    let raw = if raw.is_empty() {
        DEFAULT_ANTHROPIC_ENDPOINT
    } else {
        raw
    };
    let url = endpoint_url(raw)?;
    Some((
        url.scheme().to_string(),
        url.host_str()?.to_ascii_lowercase(),
        url.port_or_known_default()?,
    ))
}

/// The server rejects (`ENDPOINT_KEY_REBIND_DENIED`) a save that moves the
/// Anthropic endpoint to another origin while keeping the stored cloud key.
pub(in crate::tabs::settings) fn anthropic_rebind_required(
    baseline: &Value,
    current: &Value,
) -> bool {
    let key = text(current, "anthropicApiKey");
    !text(baseline, "anthropicApiKey").is_empty()
        && is_masked_or_encrypted_key(&key)
        && endpoint_origin(&text(baseline, "anthropicEndpoint"))
            != endpoint_origin(&text(current, "anthropicEndpoint"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(draft: &FormDraft<Value>, field: &str, environment: bool) -> KeyStatus {
        key_status(
            draft.baseline(),
            &draft.value().unwrap(),
            &Value::Null,
            field,
            environment,
        )
    }

    #[test]
    fn provider_api_keys_can_be_preserved_replaced_or_explicitly_cleared() {
        let baseline = json!({
            "geminiApiKey": "****1234",
            "openaiApiKey": "****",
            "anthropicApiKey": ""
        });
        let mut draft = FormDraft::new(baseline);
        assert_eq!(
            status(&draft, "geminiApiKey", false),
            KeyStatus::Saved(Some("1234".into()))
        );
        assert_eq!(
            status(&draft, "openaiApiKey", false),
            KeyStatus::Saved(None)
        );
        assert_eq!(
            status(&draft, "anthropicApiKey", false),
            KeyStatus::NotConfigured
        );
        assert_eq!(
            status(&draft, "anthropicApiKey", true),
            KeyStatus::Environment
        );
        assert!(!draft.is_dirty());

        draft.edit("geminiApiKey", json!("")).unwrap();
        assert_eq!(
            status(&draft, "geminiApiKey", false),
            KeyStatus::ClearOnSave
        );
        assert_eq!(
            status(&draft, "openaiApiKey", false),
            KeyStatus::Saved(None)
        );
        assert_eq!(
            draft.dirty_fields().collect::<Vec<_>>(),
            vec!["/geminiApiKey"]
        );

        draft.edit("geminiApiKey", json!("****1234")).unwrap();
        assert!(!draft.is_dirty());

        // A typed key is never reported as stored.
        draft
            .edit("anthropicApiKey", json!("sk-ant-fresh"))
            .unwrap();
        assert_eq!(
            status(&draft, "anthropicApiKey", false),
            KeyStatus::NewUnsaved
        );
        draft.edit("geminiApiKey", json!("replacement")).unwrap();
        assert_eq!(status(&draft, "geminiApiKey", false), KeyStatus::NewUnsaved);
        assert!(KeyStatus::NewUnsaved.usable());
        assert!(!KeyStatus::ClearOnSave.usable());
    }

    #[test]
    fn the_mask_suffix_comes_from_the_server_payload_when_the_draft_lost_it() {
        let baseline = json!({"openaiApiKey":"****"});
        assert_eq!(
            key_status(
                &baseline,
                &baseline,
                &json!({"openaiApiKey":"****9f2a"}),
                "openaiApiKey",
                false
            ),
            KeyStatus::Saved(Some("9f2a".into()))
        );
        assert_eq!(mask_suffix("****"), None);
        assert_eq!(mask_suffix("********"), None);
        assert_eq!(mask_suffix("sk-secret-value"), None);
        assert_eq!(mask_suffix("****too-long"), None);
        assert_eq!(mask_suffix("enc:v1:abcd"), None);
    }

    #[test]
    fn environment_keys_are_detected_from_status_or_capabilities() {
        let configured = json!(["gemini", "anthropic"]);
        assert!(environment_supplied("gemini", Some("env"), &json!([]), ""));
        assert!(!environment_supplied(
            "gemini",
            Some("key"),
            &configured,
            ""
        ));
        assert!(environment_supplied("gemini", None, &configured, ""));
        assert!(!environment_supplied("openai", None, &configured, ""));
        assert!(!environment_supplied(
            "anthropic",
            None,
            &configured,
            "http://127.0.0.1:8080"
        ));
        assert!(environment_supplied("anthropic", None, &configured, ""));
        assert!(is_loopback_endpoint("http://[::1]:11434"));
        assert!(is_loopback_endpoint("http://localhost:1234"));
        assert!(!is_loopback_endpoint("https://api.anthropic.com"));
    }

    #[test]
    fn moving_the_anthropic_endpoint_with_a_stored_key_needs_a_fresh_key() {
        let baseline = json!({"anthropicApiKey":"****","anthropicEndpoint":""});
        let with =
            |key: &str, endpoint: &str| json!({"anthropicApiKey":key,"anthropicEndpoint":endpoint});
        assert!(!anthropic_rebind_required(&baseline, &with("****", "")));
        // The same origin spelled out, with or without a path, is not a move.
        for same in [
            "https://api.anthropic.com",
            "https://API.anthropic.com:443/v1/",
        ] {
            assert!(!anthropic_rebind_required(&baseline, &with("****", same)));
        }
        assert!(anthropic_rebind_required(
            &baseline,
            &with("****", "http://127.0.0.1:8080")
        ));
        assert!(!anthropic_rebind_required(
            &baseline,
            &with("sk-ant-new", "http://127.0.0.1:8080")
        ));
        assert!(!anthropic_rebind_required(
            &baseline,
            &with("", "http://127.0.0.1:8080")
        ));
        let keyless = json!({"anthropicApiKey":"","anthropicEndpoint":""});
        assert!(!anthropic_rebind_required(
            &keyless,
            &with("", "http://127.0.0.1:8080")
        ));
    }

    #[test]
    fn key_status_chip_tones_match_v2_semantics() {
        assert_eq!(
            KeyStatus::Saved(Some("4f2a".into())).chip_tone(),
            Some("ok")
        );
        assert_eq!(KeyStatus::Saved(None).chip_tone(), Some("ok"));
        assert_eq!(KeyStatus::Environment.chip_tone(), Some("accent"));
        assert_eq!(KeyStatus::NewUnsaved.chip_tone(), Some("warn"));
        assert_eq!(KeyStatus::ClearOnSave.chip_tone(), Some("warn"));
        assert_eq!(KeyStatus::NotConfigured.chip_tone(), None);
    }
}
