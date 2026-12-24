//! Bodies of `/admin/settings` and of the identity-provider administration
//! routes (`/admin/oidc/*`).
//!
//! `af-api` serializes these types and the dashboard deserializes them. The
//! dashboard also manages servers on older and newer releases, so fields that
//! are missing or unknown never fail a read.

use crate::SecretString;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// Writes a [`SecretString`] in the clear. Only for bodies whose purpose is to
/// carry the secret: a new client secret, or a password being changed.
pub(crate) fn expose_secret<S: Serializer>(
    secret: &SecretString,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.expose_secret())
}

fn expose_optional_secret<S: Serializer>(
    secret: &Option<SecretString>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    secret
        .as_ref()
        .map(SecretString::expose_secret)
        .serialize(serializer)
}

/// The stored settings, as read, saved and echoed by `/admin/settings`.
///
/// Every field is optional and an absent one is left out of the JSON. In a read
/// that means the server does not know the setting. In a save it means "keep
/// what is stored", so a client can never clear a setting it could not read.
///
/// `Debug` never prints an API key (`SEC-05`).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_dashboard: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_completed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_domain: Option<String>,
    /// Masked (`****` and the last four characters) in a read. A masked value
    /// in a save keeps the stored key; an empty one removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openai_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lm_studio_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ollama_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_cli_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_cli_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini_acp_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini_acp_agent: Option<String>,
    /// Increases whenever a stored setting changes. A save that carries it is
    /// rejected if the settings changed after it was read; omitting it skips
    /// the check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
}

impl SettingsPayload {
    /// Fills every absent setting from `stored`. The revision is not a setting:
    /// it stays as it is.
    #[must_use]
    pub fn or(self, stored: Self) -> Self {
        // Destructured in full, so a new field cannot be forgotten here.
        let Self {
            ai_model,
            local_provider,
            local_model,
            system_prompt,
            language,
            timezone,
            update_channel,
            default_dashboard,
            setup_completed,
            base_domain,
            gemini_api_key,
            openai_api_key,
            lm_studio_endpoint,
            ollama_endpoint,
            anthropic_api_key,
            anthropic_endpoint,
            ai_provider,
            claude_cli_enabled,
            codex_cli_enabled,
            gemini_acp_enabled,
            gemini_acp_agent,
            revision,
        } = self;
        Self {
            ai_model: ai_model.or(stored.ai_model),
            local_provider: local_provider.or(stored.local_provider),
            local_model: local_model.or(stored.local_model),
            system_prompt: system_prompt.or(stored.system_prompt),
            language: language.or(stored.language),
            timezone: timezone.or(stored.timezone),
            update_channel: update_channel.or(stored.update_channel),
            default_dashboard: default_dashboard.or(stored.default_dashboard),
            setup_completed: setup_completed.or(stored.setup_completed),
            base_domain: base_domain.or(stored.base_domain),
            gemini_api_key: gemini_api_key.or(stored.gemini_api_key),
            openai_api_key: openai_api_key.or(stored.openai_api_key),
            lm_studio_endpoint: lm_studio_endpoint.or(stored.lm_studio_endpoint),
            ollama_endpoint: ollama_endpoint.or(stored.ollama_endpoint),
            anthropic_api_key: anthropic_api_key.or(stored.anthropic_api_key),
            anthropic_endpoint: anthropic_endpoint.or(stored.anthropic_endpoint),
            ai_provider: ai_provider.or(stored.ai_provider),
            claude_cli_enabled: claude_cli_enabled.or(stored.claude_cli_enabled),
            codex_cli_enabled: codex_cli_enabled.or(stored.codex_cli_enabled),
            gemini_acp_enabled: gemini_acp_enabled.or(stored.gemini_acp_enabled),
            gemini_acp_agent: gemini_acp_agent.or(stored.gemini_acp_agent),
            revision,
        }
    }
}

impl fmt::Debug for SettingsPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never reveal any character, prefix/suffix, or length of an API key.
        fn redact(value: &Option<String>) -> &'static str {
            match value {
                Some(value) if !value.trim().is_empty() => "[REDACTED]",
                _ => "<unset>",
            }
        }
        f.debug_struct("SettingsPayload")
            .field("ai_model", &self.ai_model)
            .field("local_provider", &self.local_provider)
            .field("local_model", &self.local_model)
            .field("system_prompt", &self.system_prompt)
            .field("language", &self.language)
            .field("timezone", &self.timezone)
            .field("update_channel", &self.update_channel)
            .field("default_dashboard", &self.default_dashboard)
            .field("setup_completed", &self.setup_completed)
            .field("base_domain", &self.base_domain)
            .field("gemini_api_key", &redact(&self.gemini_api_key))
            .field("openai_api_key", &redact(&self.openai_api_key))
            .field("lm_studio_endpoint", &self.lm_studio_endpoint)
            .field("ollama_endpoint", &self.ollama_endpoint)
            .field("anthropic_api_key", &redact(&self.anthropic_api_key))
            .field("anthropic_endpoint", &self.anthropic_endpoint)
            .field("ai_provider", &self.ai_provider)
            .field("claude_cli_enabled", &self.claude_cli_enabled)
            .field("codex_cli_enabled", &self.codex_cli_enabled)
            .field("gemini_acp_enabled", &self.gemini_acp_enabled)
            .field("gemini_acp_agent", &self.gemini_acp_agent)
            .field("revision", &self.revision)
            .finish()
    }
}

/// `GET /admin/settings`. An administrator sees which AI providers are set up;
/// a member sees which ones the account may use, and no keys or endpoints.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsResponse {
    #[serde(flatten)]
    pub settings: SettingsPayload,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_ai_providers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permitted_ai_providers: Option<Vec<String>>,
    /// Settings this build does not know, sent by a newer server.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl SettingsResponse {
    /// The body that saves these settings unchanged, for a client to apply its
    /// edits to. It holds only what the server sent: a setting that was absent
    /// from the read is absent here, so the server keeps it.
    #[must_use]
    pub fn into_update(mut self) -> Self {
        self.configured_ai_providers = None;
        if self.permitted_ai_providers.take().is_some() {
            // A member's view blanks the keys and endpoints. Sending those
            // blanks back would erase the stored values.
            let settings = &mut self.settings;
            settings.gemini_api_key = None;
            settings.openai_api_key = None;
            settings.anthropic_api_key = None;
            settings.lm_studio_endpoint = None;
            settings.ollama_endpoint = None;
            settings.anthropic_endpoint = None;
        }
        self
    }
}

impl fmt::Debug for SettingsResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsResponse")
            .field("settings", &self.settings)
            .field("configured_ai_providers", &self.configured_ai_providers)
            .field("permitted_ai_providers", &self.permitted_ai_providers)
            // Names only: an unknown setting may be a secret.
            .field("extra", &self.extra.keys())
            .finish()
    }
}

/// `PUT /admin/settings`: what is stored now, without the API keys.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsSaveResponse {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<SettingsPayload>,
}

/// An app registered with AetherFlow as its identity provider.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OidcClient {
    pub id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub created_at: String,
    /// Has no secret and signs in with PKCE only.
    pub public: bool,
    pub token_endpoint_auth_method: String,
}

/// `GET /admin/oidc/clients`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OidcClientList {
    pub clients: Vec<OidcClient>,
}

/// `POST /admin/oidc/clients`. A field of the wrong type counts as missing, so
/// the answer names the fields that are required.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OidcClientCreate {
    #[serde(deserialize_with = "default_on_mismatch")]
    pub name: String,
    #[serde(deserialize_with = "default_on_mismatch")]
    pub redirect_uris: Vec<String>,
    #[serde(deserialize_with = "default_on_mismatch")]
    pub public: bool,
    /// `none` also registers a public client.
    #[serde(
        deserialize_with = "default_on_mismatch",
        skip_serializing_if = "Option::is_none"
    )]
    pub token_endpoint_auth_method: Option<String>,
}

fn default_on_mismatch<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// `PATCH /admin/oidc/clients/{id}`. An absent or `null` field is unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OidcClientUpdate {
    #[serde(
        deserialize_with = "client_name",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        deserialize_with = "client_redirect_uris",
        skip_serializing_if = "Option::is_none"
    )]
    pub redirect_uris: Option<Vec<String>>,
}

fn client_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    typed_or(deserializer, "name must be a non-empty string")
}

fn client_redirect_uris<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<String>>, D::Error> {
    typed_or(deserializer, "redirect_uris must be a list of strings")
}

/// Reads an optional value and answers a type mismatch with `message`.
fn typed_or<'de, D, T>(deserializer: D, message: &'static str) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    serde_json::from_value(value).map_err(|_| serde::de::Error::custom(message))
}

/// The credentials of a new client, or the new secret of an existing one. This
/// is the only time the secret can be read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OidcClientCredentials {
    pub client_id: String,
    /// Empty for a public client.
    #[serde(serialize_with = "expose_secret")]
    pub client_secret: SecretString,
    // Only a new client's answer carries the rest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_uris: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Where the Google sign-in configuration comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoogleLoginSource {
    None,
    /// Environment variables.
    Env,
    /// Saved from the dashboard.
    Database,
    /// A source added by a newer server.
    #[serde(untagged)]
    Other(String),
}

/// Google sign-in on the login page. Never carries a secret, and leaves out the
/// client ID and allowlists that come from environment variables.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GoogleLoginSummary {
    pub configured: bool,
    // Servers that could not store the configuration sent only `configured`
    // and `redirectUri`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<GoogleLoginSource>,
    pub redirect_uri: Option<String>,
    pub client_id: String,
    pub has_client_secret: bool,
    pub allowed_emails: String,
    pub allowed_domains: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_configured: Option<bool>,
}

/// `PUT` and `DELETE /admin/oidc/google`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GoogleLoginResponse {
    pub google_login: GoogleLoginSummary,
}

/// `PUT /admin/oidc/google`. Without a client secret the stored one is kept.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateGoogleOAuthRequest {
    pub client_id: String,
    #[serde(
        default,
        serialize_with = "expose_optional_secret",
        skip_serializing_if = "Option::is_none"
    )]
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
            Some(secret) if !secret.is_empty() => "[REDACTED]",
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

/// `GET /admin/oidc/provider`: what another app needs to use AetherFlow as its
/// identity provider. The addresses are `null` when the request cannot name this
/// server, and `issuer_unavailable_reason` then says why.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OidcProvider {
    pub issuer: Option<String>,
    pub issuer_unavailable_reason: Option<String>,
    pub discovery_url: Option<String>,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub userinfo_endpoint: Option<String>,
    pub jwks_uri: Option<String>,
    pub revocation_endpoint: Option<String>,
    pub introspection_endpoint: Option<String>,
    pub device_authorization_endpoint: Option<String>,
    pub scopes: Vec<String>,
    pub grant_types: Vec<String>,
    pub pkce: Vec<String>,
    pub signing_alg: String,
    pub google_login: GoogleLoginSummary,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// Checks that `T` reads and writes exactly `wire`: the same keys, `null`
    /// where it had `null`, and the same number types.
    #[track_caller]
    pub(crate) fn assert_wire_format<T: Serialize + serde::de::DeserializeOwned>(wire: Value) {
        let body: T = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(body).unwrap(), wire);
    }

    #[test]
    fn identity_provider_bodies_keep_their_wire_format() {
        let client = json!({
            "id": "a1", "name": "App", "redirect_uris": ["https://app.example/cb"],
            "created_at": "2026-01-01 00:00:00", "public": true,
            "token_endpoint_auth_method": "none",
        });
        assert_wire_format::<OidcClient>(client.clone());
        assert_wire_format::<OidcClientList>(json!({"clients": [client]}));
        assert_wire_format::<OidcClientCredentials>(json!({
            "client_id": "a1", "client_secret": "", "name": "App",
            "redirect_uris": ["https://app.example/cb"], "message": "Save it",
        }));
        assert_wire_format::<OidcClientCredentials>(json!({
            "client_id": "a1", "client_secret": "s3cret",
        }));

        let google = json!({
            "configured": true, "source": "database",
            "redirectUri": "https://id.example/api/v1/public/auth/google/callback",
            "clientId": "client", "hasClientSecret": true, "allowedEmails": "a@example.test",
            "allowedDomains": "example.test", "envConfigured": false,
        });
        let unconfigured = json!({
            "configured": false, "source": "none", "redirectUri": null, "clientId": "",
            "hasClientSecret": false, "allowedEmails": "", "allowedDomains": "",
            "envConfigured": false,
        });
        assert_wire_format::<GoogleLoginResponse>(json!({"googleLogin": unconfigured}));

        let mut provider = json!({
            "issuer": "https://id.example", "issuerUnavailableReason": null,
            "discoveryUrl": "https://id.example/.well-known/openid-configuration",
            "authorizationEndpoint": "https://id.example/authorize",
            "tokenEndpoint": "https://id.example/token",
            "userinfoEndpoint": "https://id.example/userinfo",
            "jwksUri": "https://id.example/jwks",
            "revocationEndpoint": "https://id.example/revoke",
            "introspectionEndpoint": "https://id.example/introspect",
            "deviceAuthorizationEndpoint": "https://id.example/device",
            "scopes": ["openid"], "grantTypes": ["authorization_code"], "pkce": ["S256"],
            "signingAlg": "RS256", "googleLogin": google,
        });
        assert_wire_format::<OidcProvider>(provider.clone());
        // A server that cannot name itself sends `null`, never a missing key.
        provider["issuerUnavailableReason"] = json!("PEER_REQUEST_WITHOUT_PUBLIC_URL");
        for (key, value) in provider.as_object_mut().unwrap() {
            if key == "issuer"
                || key == "jwksUri"
                || key.ends_with("Url")
                || key.ends_with("Endpoint")
            {
                *value = Value::Null;
            }
        }
        assert_wire_format::<OidcProvider>(provider);

        assert_wire_format::<UpdateGoogleOAuthRequest>(json!({
            "clientId": "client", "clientSecret": "s3cret", "redirectUri": "https://id.example",
            "allowedEmails": "", "allowedDomains": "",
        }));
        assert_wire_format::<OidcClientCreate>(json!({
            "name": "App", "redirect_uris": ["https://app.example/cb"], "public": false,
        }));
        assert_wire_format::<OidcClientUpdate>(json!({"name": "App"}));
    }

    fn full_settings() -> Value {
        json!({
            "aiModel": "gemini-4-neon", "localProvider": "ollama", "localModel": "qwen",
            "systemPrompt": "Be brief", "language": "en", "timezone": "UTC",
            "updateChannel": "stable", "defaultDashboard": "overview", "setupCompleted": true,
            "baseDomain": "example.test", "geminiApiKey": "****1111", "openaiApiKey": "",
            "lmStudioEndpoint": "", "ollamaEndpoint": "http://localhost:11434",
            "anthropicApiKey": "****3333", "anthropicEndpoint": "", "aiProvider": "ollama",
            "claudeCliEnabled": false, "codexCliEnabled": true, "geminiAcpEnabled": false,
            "geminiAcpAgent": "gemini", "revision": 7,
        })
    }

    #[test]
    fn settings_keep_every_key_and_leave_out_what_is_absent() {
        let wire = full_settings();
        let settings: SettingsPayload = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&settings).unwrap(), wire);
        // Values that look empty are still values.
        assert_eq!(settings.openai_api_key.as_deref(), Some(""));
        assert_eq!(settings.claude_cli_enabled, Some(false));

        assert_eq!(
            serde_json::to_value(SettingsPayload::default()).unwrap(),
            json!({})
        );
        let partial: SettingsPayload =
            serde_json::from_value(json!({"language": "fr", "timezone": null})).unwrap();
        assert_eq!(
            serde_json::to_value(partial).unwrap(),
            json!({"language": "fr"})
        );
        // A value of the wrong type is an error, not a default.
        assert!(serde_json::from_value::<SettingsPayload>(json!({"language": 5})).is_err());
    }

    #[test]
    fn or_fills_only_absent_settings_and_never_the_revision() {
        let stored: SettingsPayload = serde_json::from_value(full_settings()).unwrap();
        let mut expected = full_settings();
        expected.as_object_mut().unwrap().remove("revision");
        assert_eq!(
            serde_json::to_value(SettingsPayload::default().or(stored.clone())).unwrap(),
            expected
        );

        let changes = SettingsPayload {
            local_model: Some(String::new()),
            setup_completed: Some(false),
            revision: Some(3),
            ..SettingsPayload::default()
        };
        expected["localModel"] = json!("");
        expected["setupCompleted"] = json!(false);
        expected["revision"] = json!(3);
        assert_eq!(serde_json::to_value(changes.or(stored)).unwrap(), expected);
    }

    #[test]
    fn settings_reads_survive_older_and_newer_servers() {
        // Older: no revision, no provider list. Newer: a setting unknown here.
        let read: SettingsResponse = serde_json::from_value(json!({
            "language": "en", "configuredAiProviders": ["ollama"], "futureSetting": {"a": 1},
        }))
        .unwrap();
        assert_eq!(read.settings.revision, None);
        assert_eq!(read.settings.timezone, None);
        assert_eq!(
            read.extra,
            BTreeMap::from([("futureSetting".to_string(), json!({"a": 1}))])
        );
        assert_eq!(
            serde_json::to_value(read.into_update()).unwrap(),
            json!({"language": "en", "futureSetting": {"a": 1}})
        );
    }

    #[test]
    fn an_update_never_returns_the_blanks_of_a_member_view() {
        let mut wire = full_settings();
        for withheld in [
            "geminiApiKey",
            "openaiApiKey",
            "anthropicApiKey",
            "lmStudioEndpoint",
            "ollamaEndpoint",
            "anthropicEndpoint",
        ] {
            wire[withheld] = json!("");
        }
        wire["permittedAiProviders"] = json!(["ollama"]);
        let read: SettingsResponse = serde_json::from_value(wire).unwrap();
        let update = serde_json::to_value(read.into_update()).unwrap();
        let update = update.as_object().unwrap();
        assert!(!update
            .keys()
            .any(|key| key.ends_with("ApiKey") || key.ends_with("Endpoint")));
        assert!(!update.contains_key("permittedAiProviders"));
        assert_eq!(update["revision"], 7);
        assert_eq!(update["localModel"], "qwen");

        // An administrator's read keeps the masked keys and real blanks.
        let mut wire = full_settings();
        wire["configuredAiProviders"] = json!([]);
        let read: SettingsResponse = serde_json::from_value(wire).unwrap();
        assert_eq!(
            serde_json::to_value(read.into_update()).unwrap(),
            full_settings()
        );
    }

    #[test]
    fn a_save_answer_without_the_saved_settings_still_decodes() {
        let saved: SettingsSaveResponse =
            serde_json::from_value(json!({"message": "Saved", "revision": 8})).unwrap();
        assert_eq!((saved.revision, saved.data), (Some(8), None));
    }

    #[test]
    fn sec05_settings_payload_debug_redacts_api_keys() {
        let payload = SettingsPayload {
            ai_model: Some("gemini-2.5-pro".into()),
            gemini_api_key: Some("AIzaSyD-gemini-plaintext-9911".into()),
            openai_api_key: Some("sk-proj-openai-plaintext-9922".into()),
            anthropic_api_key: Some("sk-ant-api03-anthropic-plaintext-9933".into()),
            base_domain: Some("example.test".into()),
            ..SettingsPayload::default()
        };
        for rendered in [format!("{payload:?}"), format!("{payload:#?}")] {
            for secret in [
                "plaintext",
                "9911",
                "9922",
                "9933",
                "AIzaSyD",
                "sk-ant",
                "sk-proj",
            ] {
                assert!(!rendered.contains(secret), "leaked {secret}: {rendered}");
            }
            assert_eq!(rendered.matches("[REDACTED]").count(), 3, "{rendered}");
            assert!(rendered.contains("gemini-2.5-pro") && rendered.contains("example.test"));
        }
        let rendered = format!("{:?}", SettingsPayload::default());
        assert_eq!(rendered.matches("<unset>").count(), 3, "{rendered}");
        assert!(!rendered.contains("[REDACTED]"));
        // Serialization (API contract) is unchanged by the redacting Debug impl.
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["geminiApiKey"], "AIzaSyD-gemini-plaintext-9911");
    }

    #[test]
    fn debug_output_never_contains_a_secret() {
        const SECRET: &str = "plaintext-9911";
        let settings = SettingsPayload {
            gemini_api_key: Some(SECRET.into()),
            openai_api_key: Some(SECRET.into()),
            anthropic_api_key: Some(SECRET.into()),
            ..SettingsPayload::default()
        };
        let response = SettingsResponse {
            settings: settings.clone(),
            extra: BTreeMap::from([("futureApiKey".to_string(), json!(SECRET))]),
            ..SettingsResponse::default()
        };
        let saved = SettingsSaveResponse {
            data: Some(settings.clone()),
            ..SettingsSaveResponse::default()
        };
        let credentials = OidcClientCredentials {
            client_secret: SECRET.into(),
            ..OidcClientCredentials::default()
        };
        let google = UpdateGoogleOAuthRequest {
            client_id: "client".into(),
            client_secret: Some(SECRET.into()),
            redirect_uri: String::new(),
            allowed_emails: String::new(),
            allowed_domains: String::new(),
        };
        for rendered in [
            format!("{settings:?}"),
            format!("{response:#?}"),
            format!("{saved:?}"),
            format!("{credentials:?}"),
            format!("{google:?}"),
        ] {
            assert!(!rendered.contains("9911"), "{rendered}");
            assert!(rendered.contains("[REDACTED]"), "{rendered}");
        }
        assert!(format!("{response:?}").contains("futureApiKey"));
        // The bodies that exist to carry the secret still do.
        assert_eq!(
            serde_json::to_value(credentials).unwrap(),
            json!({"client_id": "", "client_secret": SECRET})
        );
        assert_eq!(
            serde_json::to_value(google).unwrap()["clientSecret"],
            SECRET
        );
    }

    #[test]
    fn identity_provider_reads_survive_older_and_newer_servers() {
        let clients: OidcClientList = serde_json::from_value(json!({"clients": [{
            "id": "a", "name": "App", "redirect_uris": ["https://app.example/cb"],
            "created_at": "2026-01-01 00:00:00", "future": true,
        }]}))
        .unwrap();
        assert!(!clients.clients[0].public);

        let provider: OidcProvider = serde_json::from_value(json!({
            "issuer": "https://id.example",
            "googleLogin": {"configured": false, "redirectUri": null},
        }))
        .unwrap();
        assert_eq!(provider.google_login.source, None);
        assert_eq!(provider.google_login.env_configured, None);

        let summary: GoogleLoginSummary =
            serde_json::from_value(json!({"source": "vault"})).unwrap();
        assert_eq!(
            summary.source,
            Some(GoogleLoginSource::Other("vault".into()))
        );
        assert_eq!(serde_json::to_value(summary).unwrap()["source"], "vault");
        assert_eq!(
            serde_json::to_value(GoogleLoginSource::Database).unwrap(),
            "database"
        );
    }

    #[test]
    fn client_requests_report_wrong_types_as_the_server_always_has() {
        let create: OidcClientCreate = serde_json::from_value(json!({
            "name": 5, "redirect_uris": "https://app.example/cb", "public": "yes",
        }))
        .unwrap();
        assert_eq!(create, OidcClientCreate::default());

        for (body, message) in [
            (json!({"name": 5}), "name must be a non-empty string"),
            (
                json!({"redirect_uris": [1]}),
                "redirect_uris must be a list of strings",
            ),
        ] {
            let error = serde_json::from_value::<OidcClientUpdate>(body).unwrap_err();
            assert_eq!(error.to_string(), message);
        }
        let unchanged: OidcClientUpdate =
            serde_json::from_value(json!({"name": null, "redirect_uris": null})).unwrap();
        assert_eq!(unchanged, OidcClientUpdate::default());
    }
}
