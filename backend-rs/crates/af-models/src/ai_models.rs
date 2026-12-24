//! Shared FlowAI catalog: provider ids, model presets, the one canonical
//! provider/model matcher, and the JSON bodies of the catalog, provider status
//! and connection test.
//!
//! This module is used by both the Rust backend and the WASM frontend, so it
//! stays pure.

use crate::api_assistant::string_or_none;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

pub const DEFAULT_GEMINI: &str = "gemini-4-neon";
pub const DEFAULT_OPENAI: &str = "gpt-6.2-sol";
pub const DEFAULT_CLAUDE: &str = "claude-sonnet-5-5";

/// Provider id: Google Gemini (cloud, API key).
pub const PROVIDER_GEMINI: &str = "gemini";
/// Provider id: OpenAI (cloud, API key).
pub const PROVIDER_OPENAI: &str = "openai";
/// Provider id: Anthropic Claude (cloud, API key).
pub const PROVIDER_ANTHROPIC: &str = "anthropic";
/// Provider id: Ollama (local HTTP endpoint).
pub const PROVIDER_OLLAMA: &str = "ollama";
/// Provider id: LM Studio (local HTTP endpoint).
pub const PROVIDER_LM_STUDIO: &str = "lm-studio";
/// Provider id: Anthropic-compatible local endpoint.
pub const PROVIDER_ANTHROPIC_LOCAL: &str = "anthropic-local";
/// Provider id: Claude Code CLI subprocess.
pub const PROVIDER_CLAUDE_CLI: &str = "claude-cli";
/// Provider id: Codex CLI subprocess.
pub const PROVIDER_CODEX_CLI: &str = "codex-cli";
/// Provider id: Gemini over ACP subprocess.
pub const PROVIDER_GEMINI_ACP: &str = "gemini-acp";

/// How a provider is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    /// Hosted HTTPS API with an API key.
    Cloud,
    /// Operator-run HTTP endpoint.
    Local,
    /// Vendor CLI subprocess using the operator's own sign-in.
    Cli,
}

impl ProviderKind {
    /// Wire string: `"cloud"`, `"local"` or `"cli"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Local => "local",
            Self::Cli => "cli",
        }
    }
}

/// One selectable provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: ProviderKind,
}

/// Every provider, in display order.
pub const PROVIDERS: &[ProviderInfo] = &[
    ProviderInfo {
        id: PROVIDER_GEMINI,
        label: "Google Gemini",
        kind: ProviderKind::Cloud,
    },
    ProviderInfo {
        id: PROVIDER_OPENAI,
        label: "OpenAI",
        kind: ProviderKind::Cloud,
    },
    ProviderInfo {
        id: PROVIDER_ANTHROPIC,
        label: "Anthropic Claude",
        kind: ProviderKind::Cloud,
    },
    ProviderInfo {
        id: PROVIDER_OLLAMA,
        label: "Ollama",
        kind: ProviderKind::Local,
    },
    ProviderInfo {
        id: PROVIDER_LM_STUDIO,
        label: "LM Studio",
        kind: ProviderKind::Local,
    },
    ProviderInfo {
        id: PROVIDER_ANTHROPIC_LOCAL,
        label: "Anthropic-compatible",
        kind: ProviderKind::Local,
    },
    ProviderInfo {
        id: PROVIDER_CLAUDE_CLI,
        label: "Claude Code CLI",
        kind: ProviderKind::Cli,
    },
    ProviderInfo {
        id: PROVIDER_CODEX_CLI,
        label: "Codex CLI",
        kind: ProviderKind::Cli,
    },
    ProviderInfo {
        id: PROVIDER_GEMINI_ACP,
        label: "Gemini (ACP)",
        kind: ProviderKind::Cli,
    },
];

/// Look up a provider by exact id.
pub fn provider_info(id: &str) -> Option<&'static ProviderInfo> {
    PROVIDERS.iter().find(|p| p.id == id)
}

/// A model offered for a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub provider: &'static str,
}

const fn preset(provider: &'static str, id: &'static str, label: &'static str) -> ModelPreset {
    ModelPreset {
        id,
        label,
        provider,
    }
}

/// Canonical presets, grouped by provider in display order. The first three
/// groups are the cloud presets; `CLOUD_PRESETS` is derived from them.
pub const MODEL_PRESETS: &[ModelPreset] = &[
    preset(PROVIDER_GEMINI, "gemini-4-neon", "Gemini 4 Neon"),
    preset(PROVIDER_GEMINI, "gemini-4-carbon", "Gemini 4 Carbon"),
    preset(PROVIDER_GEMINI, "gemini-4-hydrogen", "Gemini 4 Hydrogen"),
    preset(PROVIDER_GEMINI, "gemini-3.8-flash", "Gemini 3.8 Flash"),
    preset(
        PROVIDER_GEMINI,
        "gemini-3.5-flash-lite",
        "Gemini 3.5 Flash Lite",
    ),
    preset(PROVIDER_OPENAI, "gpt-6.2-sol", "GPT-6.2 Sol"),
    preset(PROVIDER_OPENAI, "gpt-6.2-astra", "GPT-6.2 Astra"),
    preset(PROVIDER_OPENAI, "gpt-6.1-terra", "GPT-6.1 Terra"),
    preset(PROVIDER_OPENAI, "gpt-6-luna", "GPT-6 Luna"),
    preset(PROVIDER_OPENAI, "chat-latest", "ChatGPT Instant"),
    preset(PROVIDER_ANTHROPIC, "claude-sonnet-5-5", "Claude Sonnet 5.5"),
    preset(PROVIDER_ANTHROPIC, "claude-opus-5-5", "Claude Opus 5.5"),
    preset(PROVIDER_ANTHROPIC, "claude-fable-5-2", "Claude Fable 5.2"),
    preset(PROVIDER_ANTHROPIC, "claude-haiku-5-5", "Claude Haiku 5.5"),
    preset(
        PROVIDER_CLAUDE_CLI,
        "claude-sonnet-5-5",
        "Claude Sonnet 5.5",
    ),
    preset(PROVIDER_CLAUDE_CLI, "claude-opus-5-5", "Claude Opus 5.5"),
    preset(PROVIDER_CLAUDE_CLI, "claude-fable-5-2", "Claude Fable 5.2"),
    preset(PROVIDER_CLAUDE_CLI, "claude-haiku-5-5", "Claude Haiku 5.5"),
    preset(PROVIDER_CLAUDE_CLI, "opus", "Opus (alias)"),
    preset(PROVIDER_CLAUDE_CLI, "sonnet", "Sonnet (alias)"),
    preset(PROVIDER_CLAUDE_CLI, "haiku", "Haiku (alias)"),
    preset(PROVIDER_CLAUDE_CLI, "fable", "Fable (alias)"),
    preset(PROVIDER_CODEX_CLI, "gpt-6.2-sol", "GPT-6.2 Sol"),
    preset(PROVIDER_CODEX_CLI, "gpt-6.2-astra", "GPT-6.2 Astra"),
    preset(PROVIDER_CODEX_CLI, "gpt-6.1-terra", "GPT-6.1 Terra"),
    preset(PROVIDER_CODEX_CLI, "gpt-6-luna", "GPT-6 Luna"),
    preset(PROVIDER_GEMINI_ACP, "gemini-4-neon", "Gemini 4 Neon"),
    preset(PROVIDER_GEMINI_ACP, "gemini-4-carbon", "Gemini 4 Carbon"),
    preset(
        PROVIDER_GEMINI_ACP,
        "gemini-4-hydrogen",
        "Gemini 4 Hydrogen",
    ),
    preset(PROVIDER_GEMINI_ACP, "gemini-3.8-flash", "Gemini 3.8 Flash"),
    preset(
        PROVIDER_GEMINI_ACP,
        "gemini-3.5-flash-lite",
        "Gemini 3.5 Flash Lite",
    ),
];

/// Cloud (gemini/openai/anthropic) preset ids in `MODEL_PRESETS` order.
pub const CLOUD_PRESETS: &[&str] = &[
    "gemini-4-neon",
    "gemini-4-carbon",
    "gemini-4-hydrogen",
    "gemini-3.8-flash",
    "gemini-3.5-flash-lite",
    "gpt-6.2-sol",
    "gpt-6.2-astra",
    "gpt-6.1-terra",
    "gpt-6-luna",
    "chat-latest",
    "claude-sonnet-5-5",
    "claude-opus-5-5",
    "claude-fable-5-2",
    "claude-haiku-5-5",
];

/// Presets for one provider, in display order (empty for local providers).
pub fn presets_for(provider: &str) -> impl Iterator<Item = &'static ModelPreset> + '_ {
    MODEL_PRESETS.iter().filter(move |p| p.provider == provider)
}

/// The default model for a provider; `None` for local providers and unknown ids.
pub fn default_model_for(provider: &str) -> Option<&'static str> {
    match provider {
        PROVIDER_GEMINI => Some(DEFAULT_GEMINI),
        PROVIDER_OPENAI => Some(DEFAULT_OPENAI),
        PROVIDER_ANTHROPIC | PROVIDER_CLAUDE_CLI => Some(DEFAULT_CLAUDE),
        PROVIDER_CODEX_CLI => Some(DEFAULT_OPENAI),
        PROVIDER_GEMINI_ACP => Some(DEFAULT_GEMINI),
        _ => None,
    }
}

/// Whether `model` is a syntactically acceptable model id: 1..=128 chars from
/// `[A-Za-z0-9-_.:/@]`.
pub fn is_valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 128
        && model.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/' | b'@')
        })
}

fn is_openai_family(lower: &str) -> bool {
    lower.starts_with("gpt-")
        || lower == "chat-latest"
        || matches!(lower, "o1" | "o3" | "o4")
        || lower.starts_with("o1-")
        || lower.starts_with("o3-")
        || lower.starts_with("o4-")
}

/// The canonical model-to-cloud-provider matcher (trimmed, case-insensitive).
/// `gemini-*` is gemini; `gpt-*`, `chat-latest`, `o1`/`o3`/`o4` (and `o*-...`)
/// are openai; `claude-*` is anthropic; anything else is `None`.
pub fn cloud_provider_for_model(model: &str) -> Option<&'static str> {
    let lower = model.trim().to_ascii_lowercase();
    if lower.starts_with("gemini-") {
        Some(PROVIDER_GEMINI)
    } else if is_openai_family(&lower) {
        Some(PROVIDER_OPENAI)
    } else if lower.starts_with("claude-") {
        Some(PROVIDER_ANTHROPIC)
    } else {
        None
    }
}

/// Whether `model` is acceptable for `provider`. Cloud providers use
/// `cloud_provider_for_model`; CLI providers accept their vendor family (and
/// the Claude aliases for `claude-cli`); local providers accept any valid id.
pub fn model_matches_provider(provider: &str, model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    match provider {
        PROVIDER_GEMINI | PROVIDER_OPENAI | PROVIDER_ANTHROPIC => {
            cloud_provider_for_model(model) == Some(provider_static(provider))
        }
        PROVIDER_CLAUDE_CLI => {
            lower.starts_with("claude-")
                || matches!(lower.as_str(), "opus" | "sonnet" | "haiku" | "fable")
        }
        PROVIDER_CODEX_CLI => is_openai_family(&lower),
        PROVIDER_GEMINI_ACP => lower.starts_with("gemini-"),
        PROVIDER_OLLAMA | PROVIDER_LM_STUDIO | PROVIDER_ANTHROPIC_LOCAL => {
            is_valid_model_id(model.trim())
        }
        _ => false,
    }
}

fn provider_static(provider: &str) -> &'static str {
    match provider {
        PROVIDER_GEMINI => PROVIDER_GEMINI,
        PROVIDER_OPENAI => PROVIDER_OPENAI,
        _ => PROVIDER_ANTHROPIC,
    }
}

/// Names that are provider ids or well-known aliases and so can never be a
/// model id.
pub const PROVIDER_ALIASES: &[&str] = &[
    "lm-studio",
    "ollama",
    "anthropic-local",
    "localai",
    "local-test",
    "local",
    "gemini",
    "openai",
    "anthropic",
    "claude-cli",
    "codex-cli",
    "gemini-acp",
];

/// Whether `value` (trimmed, case-insensitive) is one of `PROVIDER_ALIASES`.
pub fn is_provider_alias(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    PROVIDER_ALIASES.contains(&lower.as_str())
}

// ─────────────────────────────────────────────────────────────────────────────
// JSON bodies
//
// The catalog and the provider status exist since 4.0.4; an older managed peer
// answers those paths with an error.
// ─────────────────────────────────────────────────────────────────────────────

/// A [`ProviderKind`] in JSON, with a fallback for kinds a newer server adds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiProviderKind {
    Cloud,
    Local,
    Cli,
    #[default]
    #[serde(other)]
    Unknown,
}

impl From<ProviderKind> for AiProviderKind {
    fn from(kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::Cloud => Self::Cloud,
            ProviderKind::Local => Self::Local,
            ProviderKind::Cli => Self::Cli,
        }
    }
}

/// Where a provider's configuration comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiProviderSource {
    /// A key saved in the settings.
    Key,
    /// An environment variable of the server.
    Env,
    Endpoint,
    /// An installed CLI.
    Cli,
    /// Not configured.
    None,
    /// A source this build does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// `GET /auth/ai/catalog`: the providers and models the caller may use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCatalog {
    /// Blank when the caller can use no provider.
    #[serde(default)]
    pub default_provider: String,
    #[serde(default)]
    pub default_model: String,
    pub providers: Vec<AiCatalogProvider>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCatalogProvider {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: AiProviderKind,
    #[serde(default)]
    pub configured: Option<bool>,
    #[serde(default)]
    pub source: AiProviderSource,
    /// Only CLI providers can be switched off.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Whether a chat can use it now. Required: a provider must not be offered,
    /// or quietly left out, because the answer was missing.
    pub selectable: bool,
    #[serde(default)]
    pub models: Vec<AiCatalogModel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCatalogModel {
    pub id: String,
    /// Blank when the server sent none; show the id instead.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub legacy: bool,
    /// Whether the provider itself reported the model.
    #[serde(default)]
    pub discovered: bool,
}

/// `GET /admin/ai/providers/status`
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProvidersStatus {
    #[serde(default)]
    pub run_as: AiRunAs,
    pub providers: Vec<AiProviderStatus>,
}

/// The system account CLI providers run as.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRunAs {
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub home: String,
}

/// The state of one provider. A switch that may be missing is an `Option`, so
/// it is never shown as "no".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AiProviderStatus {
    Cli(CliProviderStatus),
    Local(LocalProviderStatus),
    Cloud(CloudProviderStatus),
    /// A kind this build does not know. It is skipped.
    #[serde(other)]
    Unknown,
}

impl AiProviderStatus {
    /// `None` for an unknown kind.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Cli(status) => Some(&status.id),
            Self::Local(status) => Some(&status.id),
            Self::Cloud(status) => Some(&status.id),
            Self::Unknown => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliProviderStatus {
    pub id: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub installed: Option<bool>,
    /// `null` when not installed.
    #[serde(default)]
    pub binary: Option<String>,
    /// `null` when the CLI did not report one.
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub auth: CliSignIn,
    #[serde(default)]
    pub login_command: String,
    /// Model ids, the default first.
    #[serde(default)]
    pub models: Vec<String>,
    /// `null` when the check succeeded.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub sandbox: CliSandboxState,
    #[serde(default)]
    pub checked_at: String,
    /// Sent only when the check was skipped, and says why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliSignIn {
    #[serde(default)]
    pub state: CliAuthState,
    /// `null` when signed out or when the CLI does not say.
    #[serde(default)]
    pub method: Option<CliSignInMethod>,
    /// Always `null`: account identifiers are never reported.
    #[serde(default)]
    pub account: Option<String>,
}

/// Sign-in state reported by a CLI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAuthState {
    LoggedIn,
    LoggedOut,
    /// The CLI did not say, or the state is new to this build.
    #[default]
    #[serde(other)]
    Unknown,
}

/// How a signed-in CLI is billed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliSignInMethod {
    Subscription,
    ApiKey,
    /// A method this build does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// How much of the sandbox applies to CLI processes on the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliSandboxState {
    Enforced,
    Partial,
    Unavailable,
    Off,
    /// A state this build does not know. Never sent.
    #[default]
    #[serde(other)]
    Unknown,
}

impl CliSandboxState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforced => "enforced",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
            Self::Off => "off",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalProviderStatus {
    pub id: String,
    #[serde(default)]
    pub configured: Option<bool>,
    #[serde(default)]
    pub source: AiProviderSource,
    /// Absent for an unconfigured runtime, which was only tried at its default
    /// address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub reachable: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudProviderStatus {
    pub id: String,
    #[serde(default)]
    pub configured: Option<bool>,
    #[serde(default)]
    pub source: AiProviderSource,
}

/// `POST /admin/settings/test-ai`: the unsaved settings to test one provider
/// with. An absent field uses the saved setting.
///
/// The CLI switches are read under their camelCase settings names too. `Debug`
/// prints no key and no endpoint, which may carry a password.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "TestAiConnectionBody")]
pub struct TestAiConnectionRequest {
    /// Absent tests `gemini`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The runtime behind a local provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_provider: Option<String>,
    /// The endpoint of the tested provider. Blank means the field was cleared,
    /// which is not the same as absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lm_studio_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ollama_endpoint: Option<String>,
    /// A masked `****` key uses the saved one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openai_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_cli_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_cli_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini_acp_enabled: Option<bool>,
    /// `gemini` or `antigravity`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini_acp_agent: Option<String>,
}

impl fmt::Debug for TestAiConnectionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestAiConnectionRequest")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("local_provider", &self.local_provider)
            .finish_non_exhaustive()
    }
}

/// [`TestAiConnectionRequest`] as clients may write it. A field of the wrong
/// type counts as absent.
#[derive(Default, Deserialize)]
#[serde(default)]
struct TestAiConnectionBody {
    #[serde(deserialize_with = "string_or_none")]
    provider: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    model: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    local_provider: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    endpoint: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    anthropic_endpoint: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    lm_studio_endpoint: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    ollama_endpoint: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    gemini_api_key: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    openai_api_key: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    anthropic_api_key: Option<String>,
    claude_cli_enabled: Value,
    #[serde(rename = "claudeCliEnabled")]
    claude_cli_enabled_camel: Value,
    codex_cli_enabled: Value,
    #[serde(rename = "codexCliEnabled")]
    codex_cli_enabled_camel: Value,
    gemini_acp_enabled: Value,
    #[serde(rename = "geminiAcpEnabled")]
    gemini_acp_enabled_camel: Value,
    #[serde(deserialize_with = "string_or_none")]
    gemini_acp_agent: Option<String>,
    #[serde(rename = "geminiAcpAgent", deserialize_with = "string_or_none")]
    gemini_acp_agent_camel: Option<String>,
}

impl From<TestAiConnectionBody> for TestAiConnectionRequest {
    fn from(body: TestAiConnectionBody) -> Self {
        // On when either spelling says so.
        let flag = |snake: Value, camel: Value| match (snake.as_bool(), camel.as_bool()) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (snake, camel) => snake.or(camel),
        };
        Self {
            provider: body.provider,
            model: body.model,
            local_provider: body.local_provider,
            endpoint: body.endpoint,
            anthropic_endpoint: body.anthropic_endpoint,
            lm_studio_endpoint: body.lm_studio_endpoint,
            ollama_endpoint: body.ollama_endpoint,
            gemini_api_key: body.gemini_api_key,
            openai_api_key: body.openai_api_key,
            anthropic_api_key: body.anthropic_api_key,
            claude_cli_enabled: flag(body.claude_cli_enabled, body.claude_cli_enabled_camel),
            codex_cli_enabled: flag(body.codex_cli_enabled, body.codex_cli_enabled_camel),
            gemini_acp_enabled: flag(body.gemini_acp_enabled, body.gemini_acp_enabled_camel),
            gemini_acp_agent: body.gemini_acp_agent.or(body.gemini_acp_agent_camel),
        }
    }
}

/// The answer to a successful connection test.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestAiConnectionResponse {
    #[serde(default)]
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matcher_per_provider() {
        assert!(model_matches_provider("claude-cli", "opus"));
        assert!(model_matches_provider("claude-cli", "Fable"));
        assert!(model_matches_provider("claude-cli", "claude-haiku-5-5"));
        assert!(!model_matches_provider("anthropic", "opus"));
        assert!(!model_matches_provider("anthropic", "gpt-6-luna"));
        assert!(model_matches_provider("openai", "o3-mini"));
        assert!(!model_matches_provider("openai", "o300"));
        assert!(model_matches_provider("codex-cli", "gpt-6.1-sol"));
        assert!(model_matches_provider("codex-cli", "chat-latest"));
        assert!(!model_matches_provider("codex-cli", "claude-opus-5-5"));
        assert!(model_matches_provider("gemini-acp", "gemini-4-neon"));
        assert!(!model_matches_provider("gemini-acp", "gpt-6-luna"));
        assert!(model_matches_provider("ollama", "llama3.1:8b"));
        assert!(model_matches_provider("lm-studio", "org/model@q4"));
        assert!(!model_matches_provider("ollama", "bad model"));
        assert!(!model_matches_provider("nope", "gemini-4-argon"));
    }

    /// The type must write exactly the JSON the handlers wrote before it
    /// existed, and read it back unchanged.
    #[track_caller]
    fn assert_wire<T>(value: T, before: Value)
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + fmt::Debug,
    {
        assert_eq!(serde_json::to_value(&value).unwrap(), before);
        assert_eq!(serde_json::from_value::<T>(before).unwrap(), value);
    }

    #[test]
    fn catalog_keeps_its_wire_format() {
        assert_wire(
            AiCatalog {
                default_provider: "ollama".into(),
                default_model: "qwen3:14b".into(),
                providers: vec![AiCatalogProvider {
                    id: "ollama".into(),
                    label: "Ollama".into(),
                    kind: ProviderKind::Local.into(),
                    configured: Some(true),
                    source: AiProviderSource::Endpoint,
                    enabled: Some(true),
                    selectable: true,
                    models: vec![AiCatalogModel {
                        id: "qwen3:14b".into(),
                        label: "qwen3:14b".into(),
                        default: true,
                        legacy: false,
                        discovered: true,
                    }],
                }],
            },
            json!({
                "defaultProvider": "ollama",
                "defaultModel": "qwen3:14b",
                "providers": [{
                    "id": "ollama",
                    "label": "Ollama",
                    "kind": "local",
                    "configured": true,
                    "source": "endpoint",
                    "enabled": true,
                    "selectable": true,
                    "models": [{
                        "id": "qwen3:14b",
                        "label": "qwen3:14b",
                        "default": true,
                        "legacy": false,
                        "discovered": true,
                    }],
                }],
            }),
        );
        for kind in [ProviderKind::Cloud, ProviderKind::Local, ProviderKind::Cli] {
            assert_eq!(json!(AiProviderKind::from(kind)), kind.as_str());
        }
        for (source, name) in [
            (AiProviderSource::Key, "key"),
            (AiProviderSource::Env, "env"),
            (AiProviderSource::Endpoint, "endpoint"),
            (AiProviderSource::Cli, "cli"),
            (AiProviderSource::None, "none"),
        ] {
            assert_wire(source, json!(name));
        }

        // A newer server's kinds, sources and fields do not break the list.
        let newer: AiCatalog = serde_json::from_value(json!({
            "providers": [
                { "id": "x", "kind": "remote", "source": "vault", "selectable": true, "tier": 2 },
            ],
        }))
        .unwrap();
        assert_eq!(newer.providers[0].kind, AiProviderKind::Unknown);
        assert_eq!(newer.providers[0].source, AiProviderSource::Unknown);
        assert_eq!(newer.providers[0].configured, None);
        assert!(serde_json::from_value::<AiCatalog>(json!({ "items": [] })).is_err());
        assert!(
            serde_json::from_value::<AiCatalog>(json!({ "providers": [{ "id": "x" }] })).is_err()
        );
    }

    #[test]
    fn provider_status_keeps_its_wire_format() {
        let ready = CliProviderStatus {
            id: "claude-cli".into(),
            enabled: Some(true),
            installed: Some(true),
            binary: Some("/usr/bin/claude".into()),
            version: Some("2.1.0".into()),
            auth: CliSignIn {
                state: CliAuthState::LoggedIn,
                method: Some(CliSignInMethod::ApiKey),
                account: None,
            },
            login_command: "claude login".into(),
            models: vec!["opus".into()],
            error: None,
            sandbox: CliSandboxState::Enforced,
            checked_at: "2026-12-24T08:00:00Z".into(),
            detail: None,
        };
        let missing = CliProviderStatus {
            id: "codex-cli".into(),
            enabled: Some(false),
            installed: Some(false),
            binary: None,
            version: None,
            auth: CliSignIn::default(),
            error: Some("Not installed".into()),
            sandbox: CliSandboxState::Off,
            detail: Some("Check skipped".into()),
            ..ready.clone()
        };
        assert_wire(
            AiProvidersStatus {
                run_as: AiRunAs {
                    user: "aetherflow".into(),
                    home: "/var/lib/aetherflow/ai-cli".into(),
                },
                providers: vec![
                    AiProviderStatus::Cloud(CloudProviderStatus {
                        id: "gemini".into(),
                        configured: Some(false),
                        source: AiProviderSource::None,
                    }),
                    AiProviderStatus::Local(LocalProviderStatus {
                        id: "ollama".into(),
                        configured: Some(true),
                        source: AiProviderSource::Endpoint,
                        endpoint: Some("http://localhost:11434".into()),
                        reachable: Some(true),
                    }),
                    AiProviderStatus::Local(LocalProviderStatus {
                        id: "lm-studio".into(),
                        configured: Some(false),
                        source: AiProviderSource::None,
                        endpoint: None,
                        reachable: Some(false),
                    }),
                    AiProviderStatus::Cli(ready),
                    AiProviderStatus::Cli(missing),
                ],
            },
            json!({
                "runAs": { "user": "aetherflow", "home": "/var/lib/aetherflow/ai-cli" },
                "providers": [
                    { "id": "gemini", "kind": "cloud", "configured": false, "source": "none" },
                    {
                        "id": "ollama", "kind": "local", "configured": true,
                        "source": "endpoint", "endpoint": "http://localhost:11434",
                        "reachable": true,
                    },
                    {
                        "id": "lm-studio", "kind": "local", "configured": false,
                        "source": "none", "reachable": false,
                    },
                    {
                        "id": "claude-cli", "kind": "cli", "enabled": true, "installed": true,
                        "binary": "/usr/bin/claude", "version": "2.1.0",
                        "auth": { "state": "logged_in", "method": "api_key", "account": null },
                        "loginCommand": "claude login", "models": ["opus"], "error": null,
                        "sandbox": "enforced", "checkedAt": "2026-12-24T08:00:00Z",
                    },
                    {
                        "id": "codex-cli", "kind": "cli", "enabled": false, "installed": false,
                        "binary": null, "version": null,
                        "auth": { "state": "unknown", "method": null, "account": null },
                        "loginCommand": "claude login", "models": ["opus"],
                        "error": "Not installed", "sandbox": "off",
                        "checkedAt": "2026-12-24T08:00:00Z", "detail": "Check skipped",
                    },
                ],
            }),
        );
        for (state, name) in [
            (CliSandboxState::Enforced, "enforced"),
            (CliSandboxState::Partial, "partial"),
            (CliSandboxState::Unavailable, "unavailable"),
            (CliSandboxState::Off, "off"),
        ] {
            assert_wire(state, json!(name));
            assert_eq!(state.as_str(), name);
        }
        assert_wire(CliAuthState::LoggedOut, json!("logged_out"));
        assert_wire(CliSignInMethod::Subscription, json!("subscription"));
    }

    #[test]
    fn unknown_provider_states_are_skipped_safely() {
        let status: AiProvidersStatus = serde_json::from_value(json!({
            "providers": [
                { "id": "x", "kind": "remote", "region": "eu" },
                {
                    "id": "claude-cli", "kind": "cli", "installed": true, "sandbox": "vm",
                    "auth": { "state": "expired", "method": "sso" },
                },
            ],
        }))
        .unwrap();
        assert_eq!(status.providers[0], AiProviderStatus::Unknown);
        assert_eq!(status.providers[0].id(), None);
        assert_eq!(status.providers[1].id(), Some("claude-cli"));
        let AiProviderStatus::Cli(cli) = &status.providers[1] else {
            panic!("expected a CLI provider");
        };
        assert_eq!(cli.auth.state, CliAuthState::Unknown);
        assert_eq!(cli.auth.method, Some(CliSignInMethod::Unknown));
        assert_eq!(cli.sandbox, CliSandboxState::Unknown);
        assert_eq!(cli.enabled, None);
        assert!(serde_json::from_value::<AiProvidersStatus>(json!({ "runAs": {} })).is_err());
    }

    #[test]
    fn test_requests_read_as_before_and_print_no_key() {
        assert_wire(
            TestAiConnectionRequest {
                provider: Some("ollama".into()),
                local_provider: Some("ollama".into()),
                endpoint: Some(String::new()),
                ollama_endpoint: Some(String::new()),
                ..Default::default()
            },
            json!({
                "provider": "ollama",
                "local_provider": "ollama",
                "endpoint": "",
                "ollama_endpoint": "",
            }),
        );
        assert_wire(
            TestAiConnectionRequest {
                provider: Some("gemini-acp".into()),
                gemini_acp_enabled: Some(false),
                gemini_acp_agent: Some("gemini".into()),
                ..Default::default()
            },
            json!({
                "provider": "gemini-acp",
                "gemini_acp_enabled": false,
                "gemini_acp_agent": "gemini",
            }),
        );

        let read = |body: Value| serde_json::from_value::<TestAiConnectionRequest>(body).unwrap();
        // Either spelling switches a CLI on, also when a body carries both.
        let both = read(json!({
            "claude_cli_enabled": false,
            "claudeCliEnabled": true,
            "codexCliEnabled": true,
            "gemini_acp_enabled": true,
            "geminiAcpEnabled": "yes",
            "geminiAcpAgent": "antigravity",
        }));
        assert_eq!(both.claude_cli_enabled, Some(true));
        assert_eq!(both.codex_cli_enabled, Some(true));
        assert_eq!(both.gemini_acp_enabled, Some(true));
        assert_eq!(both.gemini_acp_agent.as_deref(), Some("antigravity"));
        assert_eq!(
            read(json!({
                "provider": 1, "model": null, "endpoint": null, "gemini_api_key": false,
                "claude_cli_enabled": "yes", "unknown": {},
            })),
            TestAiConnectionRequest::default()
        );

        let printed = format!(
            "{:?}",
            TestAiConnectionRequest {
                provider: Some("openai".into()),
                endpoint: Some("http://user:fixture-secret@localhost".into()),
                gemini_api_key: Some("fixture-secret".into()),
                openai_api_key: Some("fixture-secret".into()),
                anthropic_api_key: Some("fixture-secret".into()),
                ..Default::default()
            }
        );
        assert!(printed.contains("openai"));
        assert!(!printed.contains("fixture-secret"), "{printed}");
        assert_wire(
            TestAiConnectionResponse {
                message: "ollama connection successful".into(),
            },
            json!({ "message": "ollama connection successful" }),
        );
    }
}
