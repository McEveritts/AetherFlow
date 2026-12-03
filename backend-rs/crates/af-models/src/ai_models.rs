//! Shared FlowAI catalog: provider ids, model presets and the one canonical
//! provider/model matcher.
//!
//! This module is used by both the Rust backend and the WASM frontend, so it
//! stays dependency-free and pure.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matcher_cloud() {
        assert_eq!(cloud_provider_for_model("gemini-4-argon"), Some("gemini"));
        assert_eq!(cloud_provider_for_model("  GPT-6.2-Sol "), Some("openai"));
        assert_eq!(cloud_provider_for_model("chat-latest"), Some("openai"));
        assert_eq!(cloud_provider_for_model("O3-Mini"), Some("openai"));
        assert_eq!(cloud_provider_for_model("o3"), Some("openai"));
        assert_eq!(cloud_provider_for_model("o1-preview"), Some("openai"));
        assert_eq!(cloud_provider_for_model("o4"), Some("openai"));
        assert_eq!(cloud_provider_for_model("o300"), None);
        assert_eq!(
            cloud_provider_for_model("claude-opus-5-5"),
            Some("anthropic")
        );
        assert_eq!(cloud_provider_for_model("opus"), None);
        assert_eq!(cloud_provider_for_model("llama3"), None);
        assert_eq!(cloud_provider_for_model(""), None);
    }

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

    #[test]
    fn model_id_validity() {
        assert!(is_valid_model_id("a"));
        assert!(!is_valid_model_id(""));
        assert!(!is_valid_model_id(&"a".repeat(129)));
        assert!(is_valid_model_id(&"a".repeat(128)));
        assert!(!is_valid_model_id("a b"));
    }

    #[test]
    fn aliases() {
        assert!(is_provider_alias("Ollama"));
        assert!(is_provider_alias("gemini-acp"));
        assert!(!is_provider_alias("gemini-4-argon"));
    }

    #[test]
    fn presets_for_ordering_and_defaults() {
        let gemini: Vec<_> = presets_for("gemini").map(|p| p.id).collect();
        assert_eq!(gemini.first(), Some(&"gemini-4-neon"));
        assert_eq!(gemini.last(), Some(&"gemini-3.5-flash-lite"));
        assert_eq!(gemini.len(), 5);
        let openai: Vec<_> = presets_for("openai").map(|p| p.id).collect();
        assert_eq!(openai.first(), Some(&"gpt-6.2-sol"));
        assert_eq!(openai.len(), 5);
        let anthropic: Vec<_> = presets_for("anthropic").map(|p| p.id).collect();
        assert_eq!(anthropic.first(), Some(&"claude-sonnet-5-5"));
        assert_eq!(anthropic.len(), 4);
        let codex: Vec<_> = presets_for("codex-cli").map(|p| p.id).collect();
        assert_eq!(
            codex,
            [
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "gpt-6.1-terra",
                "gpt-6-luna"
            ]
        );
        let claude_cli: Vec<_> = presets_for("claude-cli").map(|p| p.id).collect();
        assert_eq!(&claude_cli[4..], ["opus", "sonnet", "haiku", "fable"]);
        assert_eq!(presets_for("ollama").count(), 0);
        assert_eq!(default_model_for("claude-cli"), Some("claude-sonnet-5-5"));
        assert_eq!(default_model_for("codex-cli"), Some("gpt-6.2-sol"));
        assert_eq!(default_model_for("gemini-acp"), Some("gemini-4-neon"));
        assert_eq!(default_model_for("ollama"), None);
        for p in PROVIDERS {
            if let Some(model) = default_model_for(p.id) {
                assert!(presets_for(p.id).any(|m| m.id == model), "{}", p.id);
            }
        }
    }

    #[test]
    fn presets_are_well_formed() {
        for p in MODEL_PRESETS {
            assert!(!p.label.trim().is_empty(), "{}", p.id);
            assert!(is_valid_model_id(p.id), "{}", p.id);
            assert!(provider_info(p.provider).is_some(), "{}", p.provider);
            assert!(
                model_matches_provider(p.provider, p.id),
                "{} for {}",
                p.id,
                p.provider
            );
        }
        for p in PROVIDERS {
            let ids: Vec<_> = presets_for(p.id).map(|m| m.id).collect();
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(ids.len(), sorted.len(), "duplicate preset for {}", p.id);
        }
    }

    #[test]
    fn cloud_presets_match_table() {
        let derived: Vec<_> = MODEL_PRESETS
            .iter()
            .filter(|p| provider_info(p.provider).is_some_and(|i| i.kind == ProviderKind::Cloud))
            .map(|p| p.id)
            .collect();
        assert_eq!(derived, CLOUD_PRESETS);
        assert_eq!(ProviderKind::Cli.as_str(), "cli");
    }
}
