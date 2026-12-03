use super::cli_agents::{self, AcpAgent, CliError, CliProvider, CliRuntime, CliTurn};
use af_models::ai_models::{
    self, ProviderKind, DEFAULT_CLAUDE, DEFAULT_GEMINI, DEFAULT_OPENAI, MODEL_PRESETS,
};
use rusqlite::OptionalExtension as _;
use serde::{Deserialize, Serialize};
use std::env;
use std::net::IpAddr;

pub(super) const DEFAULT_ANTHROPIC_LOCAL_ENDPOINT: &str = "http://127.0.0.1:8081";
pub(super) const DEFAULT_OLLAMA_ENDPOINT: &str = "http://localhost:11434";
pub(super) const DEFAULT_LM_STUDIO_ENDPOINT: &str = "http://localhost:1234";

pub(super) fn allow_user_cloud_ai_providers() -> bool {
    env::var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|v| v == "1" || v == "true")
}

pub(crate) fn member_may_use_provider(
    provider_type: &str,
    anthropic_has_key: bool,
    anthropic_endpoint: &str,
) -> bool {
    provider_type == "localai"
        || (provider_type == "anthropic"
            && !anthropic_has_key
            && is_loopback_ai_endpoint(anthropic_endpoint))
        || allow_user_cloud_ai_providers()
}

pub(crate) fn is_self_target_ai_endpoint(raw: &str) -> bool {
    let api_port = env::var("PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(8080);
    let bind_addr = env::var("BIND_ADDR").ok();
    is_self_target_ai_endpoint_with(raw, api_port, bind_addr.as_deref())
}

pub(super) fn is_self_target_ai_endpoint_with(
    raw: &str,
    api_port: u16,
    bind_addr: Option<&str>,
) -> bool {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    let Some(port) = parsed.port_or_known_default() else {
        return false;
    };
    if port != api_port {
        return false;
    }
    let Some(host_raw) = parsed.host_str() else {
        return false;
    };
    let host = host_raw.trim_matches(['[', ']']);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let canon = ip.to_canonical();
        if canon.is_loopback() || canon.is_unspecified() {
            return true;
        }
        if let Some(bind) = bind_addr.map(str::trim).filter(|s| !s.is_empty()) {
            let bind_clean = bind.trim_matches(['[', ']']);
            if let Ok(bind_ip) = bind_clean.parse::<IpAddr>() {
                if bind_ip.to_canonical() == canon {
                    return true;
                }
            }
        }
        return false;
    }
    if let Some(bind) = bind_addr.map(str::trim).filter(|s| !s.is_empty()) {
        let bind_clean = bind.trim_matches(['[', ']']);
        if host.eq_ignore_ascii_case(bind_clean) {
            return true;
        }
    }
    false
}

// Older configurations can still request models omitted from the current picker.
pub(super) const LEGACY_CLOUD_MODELS: &[&str] = &[
    "gemini-4-argon",
    "gemini-3.6-flash",
    "gemini-3.1-pro-preview",
    "gemini-3-flash-preview",
    "gemini-3.1-flash-lite-preview",
    "gemini-3-pro-image-preview",
    "gemini-3.1-flash-image-preview",
    "gemini-2.5-pro",
    "gemini-2.5-flash",
    "gemini-2.5-flash-lite",
    "gemini-2.0-flash",
    "gemini-2.0-flash-lite",
    "gemini-1.5-pro",
    "gemini-1.5-flash",
    "gpt-6-astra",
    "gpt-6.1-sol",
    "gpt-4o",
    "gpt-4o-mini",
    "o3",
    "claude-fable-5-1",
    "claude-opus-5-6",
    "claude-sonnet-4-5",
    "claude-opus-4-6",
];

pub(super) fn allowed_cloud_model(model: &str) -> bool {
    MODEL_PRESETS.iter().any(|preset| preset.id == model) || LEGACY_CLOUD_MODELS.contains(&model)
}

pub(crate) fn is_forbidden_model_alias(model_id: &str) -> bool {
    model_id.trim().is_empty() || ai_models::is_provider_alias(model_id)
}

pub(super) fn is_local_provider_id(provider: &str) -> bool {
    ai_models::provider_info(provider).is_some_and(|p| p.kind == ProviderKind::Local)
}

/// Whether a stored default provider accepts a request's model override. Local
/// runtimes accept any id, but not a hosted model name.
pub(super) fn default_provider_accepts(provider: &str, model: &str) -> bool {
    if is_local_provider_id(provider) {
        ai_models::cloud_provider_for_model(model).is_none()
    } else {
        ai_models::model_matches_provider(provider, model)
    }
}

/// The model to send to `provider`: the configured one when it fits, otherwise
/// the provider's default.
pub(super) fn model_for_provider<'a>(provider: &str, configured: &'a str) -> &'a str {
    match ai_models::default_model_for(provider) {
        Some(default) if !ai_models::model_matches_provider(provider, configured) => default,
        _ => configured,
    }
}

/// The model a CLI turn gets when the request names none. An ACP agent's
/// inventory is its own, so it keeps its default unless the stored default
/// provider and model select one. Other providers fall back to a preset.
pub(super) fn cli_default_model<'a>(ps: &'a ProviderSettings, provider: &str) -> &'a str {
    if provider != ai_models::PROVIDER_GEMINI_ACP {
        return model_for_provider(provider, &ps.default_model);
    }
    if ps.ai_provider == provider && ai_models::model_matches_provider(provider, &ps.default_model)
    {
        &ps.default_model
    } else {
        ""
    }
}

pub(crate) fn is_valid_local_model_id(model_id: &str) -> bool {
    let trimmed = model_id.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && !is_forbidden_model_alias(trimmed)
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '@'))
}

pub(super) fn is_valid_gemini_model_id(model_id: &str) -> bool {
    let trimmed = model_id.trim();
    trimmed.starts_with("gemini-")
        && trimmed.len() <= 128
        && !trimmed.contains("..")
        && !is_forbidden_model_alias(trimmed)
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn build_versioned_endpoint_url(validated_base: &str, v1_subpath: &str) -> String {
    let trimmed = validated_base.trim_end_matches('/');
    let without_v1 = trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let clean_subpath = v1_subpath.trim_start_matches('/');
    format!("{without_v1}/v1/{clean_subpath}")
}

pub(super) fn split_runtime_prefixed_model(raw: &str) -> (Option<&'static str>, &str) {
    let trimmed = raw.trim();
    for runtime in ["lm-studio", "ollama", "anthropic-local"] {
        if let Some(rest) = trimmed.strip_prefix(runtime) {
            if let Some(model_part) = rest.strip_prefix(':') {
                let model_trimmed = model_part.trim();
                if !model_trimmed.is_empty() {
                    return (Some(runtime), model_trimmed);
                }
            }
        }
    }
    (None, trimmed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposedAction {
    #[serde(rename = "type")]
    pub action_type: String,
    pub action_id: i64,
    pub title: String,
    pub description: String,
    pub danger_level: String,
    pub impact: String,
}

/// Resolved AI provider configuration. `Debug` is implemented manually so API keys are never
/// printed in plaintext by `{:?}` logging (`SEC-05`).
#[derive(Clone)]
pub struct ProviderSettings {
    pub gemini_api_key: String,
    pub openai_api_key: String,
    pub anthropic_api_key: String,
    pub anthropic_endpoint: String,
    pub lm_studio_endpoint: String,
    pub ollama_endpoint: String,
    pub default_model: String,
    pub local_provider: String,
    pub local_model: String,
    /// The runtime the settings assign `local_model` to; empty when unassigned.
    pub local_model_runtime: String,
    pub system_prompt: String,
    /// The explicit default provider; empty keeps inference from the model.
    pub ai_provider: String,
    pub claude_cli_enabled: bool,
    pub codex_cli_enabled: bool,
    pub gemini_acp_enabled: bool,
    pub gemini_acp_agent: String,
}

impl ProviderSettings {
    pub(super) fn cli_enabled(&self, provider: CliProvider) -> bool {
        match provider {
            CliProvider::Claude => self.claude_cli_enabled,
            CliProvider::Codex => self.codex_cli_enabled,
            CliProvider::GeminiAcp => self.gemini_acp_enabled,
        }
    }

    pub(super) fn acp_agent(&self) -> AcpAgent {
        AcpAgent::parse(&self.gemini_acp_agent).unwrap_or_default()
    }

    /// Whether the explicit default provider is a subscription CLI.
    pub(crate) fn defaults_to_cli(&self) -> bool {
        CliProvider::from_id(&self.ai_provider).is_some()
    }
}

/// Renders a secret for `Debug` output: `"<unset>"` when empty, `"[REDACTED]"` otherwise.
/// Never reveals any character, prefix, suffix, or the length of the secret.
fn redacted_secret_debug(value: &str) -> &'static str {
    if value.trim().is_empty() {
        "<unset>"
    } else {
        "[REDACTED]"
    }
}

impl std::fmt::Debug for ProviderSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderSettings")
            .field(
                "gemini_api_key",
                &redacted_secret_debug(&self.gemini_api_key),
            )
            .field(
                "openai_api_key",
                &redacted_secret_debug(&self.openai_api_key),
            )
            .field(
                "anthropic_api_key",
                &redacted_secret_debug(&self.anthropic_api_key),
            )
            .field("anthropic_endpoint", &self.anthropic_endpoint)
            .field("lm_studio_endpoint", &self.lm_studio_endpoint)
            .field("ollama_endpoint", &self.ollama_endpoint)
            .field("default_model", &self.default_model)
            .field("local_provider", &self.local_provider)
            .field("local_model", &self.local_model)
            .field("local_model_runtime", &self.local_model_runtime)
            .field("system_prompt", &self.system_prompt)
            .field("ai_provider", &self.ai_provider)
            .field("claude_cli_enabled", &self.claude_cli_enabled)
            .field("codex_cli_enabled", &self.codex_cli_enabled)
            .field("gemini_acp_enabled", &self.gemini_acp_enabled)
            .field("gemini_acp_agent", &self.gemini_acp_agent)
            .finish()
    }
}

pub(super) fn select_gemini_model_from_setting(raw_ai_model: Option<&str>) -> String {
    if let Some(m) = raw_ai_model.map(str::trim).filter(|s| !s.is_empty()) {
        if is_valid_gemini_model_id(m) {
            return m.to_string();
        }
    }
    DEFAULT_GEMINI.to_string()
}

pub(super) fn resolve_configured_gemini_model() -> String {
    let configured = af_db::get_read_conn().ok().and_then(|conn| {
        conn.query_row(
            "SELECT COALESCE(ai_model, '') FROM settings WHERE id = 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
    });
    select_gemini_model_from_setting(configured.as_deref())
}

pub fn resolve_provider_settings() -> ProviderSettings {
    let mut ps = ProviderSettings {
        gemini_api_key: String::new(),
        openai_api_key: String::new(),
        anthropic_api_key: String::new(),
        anthropic_endpoint: String::new(),
        lm_studio_endpoint: String::new(),
        ollama_endpoint: String::new(),
        default_model: DEFAULT_GEMINI.to_string(),
        local_provider: String::new(),
        local_model: String::new(),
        local_model_runtime: String::new(),
        system_prompt: "You are FlowAI, a helpful server assistant.".to_string(),
        ai_provider: String::new(),
        claude_cli_enabled: false,
        codex_cli_enabled: false,
        gemini_acp_enabled: false,
        gemini_acp_agent: "gemini".to_string(),
    };

    match af_db::get_read_conn() {
        Ok(conn) => {
            if let Err(err) = conn
                .query_row(
                    "SELECT COALESCE(gemini_api_key, ''), COALESCE(openai_api_key, ''), COALESCE(anthropic_api_key, ''), \
                     COALESCE(anthropic_endpoint, ''), COALESCE(lm_studio_endpoint, ''), COALESCE(ollama_endpoint, ''), \
                     COALESCE(ai_model, ''), COALESCE(system_prompt, ''), \
                     COALESCE(local_provider, ''), COALESCE(local_model, ''), COALESCE(ai_provider, ''), \
                     COALESCE(claude_cli_enabled, 0), COALESCE(codex_cli_enabled, 0), \
                     COALESCE(gemini_acp_enabled, 0), COALESCE(gemini_acp_agent, 'gemini') \
                     FROM settings WHERE id = 1",
                    [],
                    |r| {
                        ps.gemini_api_key = r.get(0)?;
                        ps.openai_api_key = r.get(1)?;
                        ps.anthropic_api_key = r.get(2)?;
                        ps.anthropic_endpoint = r.get(3)?;
                        ps.lm_studio_endpoint = r.get(4)?;
                        ps.ollama_endpoint = r.get(5)?;
                        let m: String = r.get(6)?;
                        let trimmed_m = m.trim();
                        if !trimmed_m.is_empty() {
                            let (prefixed_rt, clean_m) = split_runtime_prefixed_model(trimmed_m);
                            if let Some(rt) = prefixed_rt {
                                ps.local_provider = rt.to_string();
                                ps.default_model = clean_m.to_string();
                                if !is_forbidden_model_alias(clean_m) {
                                    ps.local_model = clean_m.to_string();
                                }
                            } else if matches!(trimmed_m, "lm-studio" | "ollama" | "anthropic-local") {
                                ps.local_provider = trimmed_m.to_string();
                                ps.default_model = trimmed_m.to_string();
                            } else {
                                ps.default_model = clean_m.to_string();
                                if !allowed_cloud_model(clean_m)
                                    && is_valid_local_model_id(clean_m)
                                {
                                    ps.local_model = clean_m.to_string();
                                }
                            }
                        }
                        let sp: String = r.get(7)?;
                        if !sp.is_empty() {
                            ps.system_prompt = sp;
                        }
                        let local_provider: String = r.get(8)?;
                        let local_model: String = r.get(9)?;
                        if is_valid_local_model_id(local_model.trim()) {
                            ps.local_model = local_model.trim().to_owned();
                        }
                        if !allowed_cloud_model(ps.default_model.as_str())
                            && matches!(
                                local_provider.trim(),
                                "lm-studio" | "ollama" | "anthropic-local"
                            )
                        {
                            ps.local_provider = local_provider.trim().to_owned();
                        }
                        let ai_provider: String = r.get(10)?;
                        if let Some(info) = ai_models::provider_info(ai_provider.trim()) {
                            ps.ai_provider = info.id.to_string();
                            // An explicit default overrides the legacy runtime choice.
                            if info.kind == ProviderKind::Local {
                                ps.local_provider = info.id.to_string();
                                let (_, clean_m) = split_runtime_prefixed_model(&m);
                                if is_valid_local_model_id(clean_m) {
                                    ps.default_model = clean_m.to_string();
                                    ps.local_model = clean_m.to_string();
                                }
                            } else {
                                ps.local_provider.clear();
                                ps.default_model = m.trim().to_string();
                                ps.local_model = local_model.trim().to_owned();
                                if !is_valid_local_model_id(&ps.local_model) {
                                    ps.local_model.clear();
                                }
                            }
                        }
                        // Kept apart from `local_provider`, which routing clears
                        // when the default is not local.
                        ps.local_model_runtime = if is_local_provider_id(&ps.ai_provider) {
                            ps.ai_provider.clone()
                        } else if is_local_provider_id(local_provider.trim()) {
                            local_provider.trim().to_owned()
                        } else {
                            split_runtime_prefixed_model(&m)
                                .0
                                .unwrap_or_default()
                                .to_owned()
                        };
                        ps.claude_cli_enabled = r.get(11)?;
                        ps.codex_cli_enabled = r.get(12)?;
                        ps.gemini_acp_enabled = r.get(13)?;
                        ps.gemini_acp_agent = r.get(14)?;
                        Ok(())
                    },
                )
                .optional()
            {
                tracing::warn!(%err, "Failed to read AI provider settings from SQLite; falling back to defaults/env");
            }
        }
        Err(err) => {
            tracing::warn!(%err, "SQLite unavailable when reading AI provider settings; falling back to defaults/env");
        }
    }

    if !ps.gemini_api_key.is_empty() {
        ps.gemini_api_key = af_db::decrypt_key(&ps.gemini_api_key).unwrap_or_default();
    }
    if !ps.openai_api_key.is_empty() {
        ps.openai_api_key = af_db::decrypt_key(&ps.openai_api_key).unwrap_or_default();
    }
    if !ps.anthropic_api_key.is_empty() {
        ps.anthropic_api_key = af_db::decrypt_key(&ps.anthropic_api_key).unwrap_or_default();
    }

    if ps.gemini_api_key.is_empty() {
        ps.gemini_api_key = env::var("GEMINI_API_KEY").unwrap_or_default();
    }
    if ps.openai_api_key.is_empty() {
        ps.openai_api_key = env::var("OPENAI_API_KEY").unwrap_or_default();
    }
    if ps.anthropic_api_key.is_empty() {
        ps.anthropic_api_key = env::var("ANTHROPIC_API_KEY").unwrap_or_default();
    }
    if ps.ollama_endpoint.trim().is_empty() {
        ps.ollama_endpoint = unset_local_endpoint("ollama");
    }
    if ps.lm_studio_endpoint.trim().is_empty() {
        ps.lm_studio_endpoint = unset_local_endpoint("lm-studio");
    }

    ps
}

/// What a local runtime's endpoint resolves to when its setting is empty: the
/// environment variable, or nothing, which selects the default address.
pub(super) fn unset_local_endpoint(runtime: &str) -> String {
    let variable = match runtime {
        "ollama" => "OLLAMA_ENDPOINT",
        "lm-studio" => "LM_STUDIO_ENDPOINT",
        _ => return String::new(),
    };
    env::var(variable)
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
}

fn sanitize_chat_history_role(raw_role: &str) -> &'static str {
    match raw_role.trim().to_ascii_lowercase().as_str() {
        "assistant" | "model" => "assistant",
        _ => "user",
    }
}

pub(super) fn sanitize_chat_history(history: Vec<ChatMessage>) -> Vec<ChatMessage> {
    history
        .into_iter()
        .map(|mut msg| {
            msg.role = sanitize_chat_history_role(&msg.role).to_string();
            msg
        })
        .collect()
}

pub(super) fn infer_local_runtime(provider_hint: &str, ps: &ProviderSettings) -> &'static str {
    match provider_hint.trim() {
        "ollama" => return "ollama",
        "lm-studio" => return "lm-studio",
        "anthropic-local" => return "anthropic-local",
        _ => {}
    }
    match ps.local_provider.as_str() {
        "ollama" => return "ollama",
        "lm-studio" => return "lm-studio",
        "anthropic-local" => return "anthropic-local",
        _ => {}
    }
    let anthropic_ep = ps.anthropic_endpoint.trim();
    if !anthropic_ep.is_empty() && anthropic_ep != "https://api.anthropic.com" {
        return "anthropic-local";
    }
    let ollama_ep = ps.ollama_endpoint.trim();
    let lm_ep = ps.lm_studio_endpoint.trim();
    if !ollama_ep.is_empty()
        && ollama_ep != "http://localhost:11434"
        && (lm_ep.is_empty() || lm_ep == "http://localhost:1234")
    {
        return "ollama";
    }
    "lm-studio"
}

/// The dispatch target for a provider hint and model: a cloud or CLI provider
/// id, or `"localai"` for any local runtime.
pub(super) fn resolve_provider(provider_hint: &str, model_id: &str) -> &'static str {
    let hint = provider_hint.trim();
    if hint == "localai" {
        return "localai";
    }
    if let Some(info) = ai_models::provider_info(hint) {
        return match info.kind {
            ProviderKind::Local => "localai",
            ProviderKind::Cloud | ProviderKind::Cli => info.id,
        };
    }
    if let Some(provider) = ai_models::cloud_provider_for_model(model_id) {
        provider
    } else if !allowed_cloud_model(model_id) && is_valid_local_model_id(model_id) {
        "localai"
    } else {
        "gemini"
    }
}

const MAX_AI_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

pub(super) async fn read_bounded_ai_response_bytes(
    mut resp: reqwest::Response,
) -> anyhow::Result<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        if len > MAX_AI_RESPONSE_BYTES as u64 {
            anyhow::bail!(
                "AI response payload exceeds {} byte limit",
                MAX_AI_RESPONSE_BYTES
            );
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > MAX_AI_RESPONSE_BYTES {
            anyhow::bail!(
                "AI response payload exceeds {} byte limit",
                MAX_AI_RESPONSE_BYTES
            );
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

pub(super) async fn call_gemini_api(
    api_key: &str,
    model_name: &str,
    system_prompt: &str,
    history: &[ChatMessage],
    message: &str,
) -> anyhow::Result<String> {
    let clean_model = model_name.trim();
    if !is_valid_gemini_model_id(clean_model) {
        anyhow::bail!("Invalid Gemini model identifier '{}'", clean_model);
    }
    if api_key.trim().is_empty() {
        anyhow::bail!("gemini API key not configured. Set it in Settings \u{2192} FlowAI Engine");
    }
    let client = af_services::streaming_http_client_builder()
        .timeout(std::time::Duration::from_secs(90))
        .build()?;

    let mut contents = Vec::new();
    for hm in history {
        let role = if sanitize_chat_history_role(&hm.role) == "assistant" {
            "model"
        } else {
            "user"
        };
        contents.push(serde_json::json!({
            "role": role,
            "parts": [{ "text": hm.text }],
        }));
    }
    contents.push(serde_json::json!({
        "role": "user",
        "parts": [{ "text": message }],
    }));

    let mut body = serde_json::json!({ "contents": contents });
    if !system_prompt.trim().is_empty() {
        body["systemInstruction"] = serde_json::json!({
            "parts": [{ "text": system_prompt }]
        });
    }

    let send_for_model = |m: &str| {
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
            m
        );
        client
            .post(url)
            .header("x-goog-api-key", api_key.trim())
            .json(&body)
            .send()
    };

    let mut resp = send_for_model(clean_model).await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND && clean_model == DEFAULT_GEMINI {
        resp = send_for_model("gemini-3.8-flash").await?;
    }

    let status = resp.status();
    let raw_bytes = read_bounded_ai_response_bytes(resp).await?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&raw_bytes);
        anyhow::bail!("gemini API error ({}): {}", status, text);
    }

    let val: serde_json::Value = serde_json::from_slice(&raw_bytes)?;
    let mut out = String::new();
    if let Some(parts) = val
        .pointer("/candidates/0/content/parts")
        .and_then(|v| v.as_array())
    {
        for p in parts {
            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                out.push_str(t);
            }
        }
    }
    Ok(out)
}

pub(super) fn ai_endpoint_origin_tuple(raw: &str) -> Option<(String, String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some((parsed.scheme().to_ascii_lowercase(), host, port))
}

pub(crate) fn is_loopback_ai_endpoint(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

pub(super) async fn call_openai_compatible_api(
    endpoint: &str,
    api_key: &str,
    model_name: &str,
    system_prompt: &str,
    history: &[ChatMessage],
    message: &str,
) -> anyhow::Result<String> {
    if is_forbidden_model_alias(model_name) {
        anyhow::bail!(
            "Invalid AI model identifier '{}': provider or locality aliases cannot be sent as inference model IDs",
            model_name.trim()
        );
    }
    let client = af_services::streaming_http_client_builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()?;

    let mut messages = Vec::new();
    if !system_prompt.trim().is_empty() {
        messages.push(serde_json::json!({ "role": "system", "content": system_prompt }));
    }
    for hm in history {
        let safe_role = sanitize_chat_history_role(&hm.role);
        messages.push(serde_json::json!({ "role": safe_role, "content": hm.text }));
    }
    messages.push(serde_json::json!({ "role": "user", "content": message }));

    if is_self_target_ai_endpoint(endpoint) {
        anyhow::bail!(
            "AI_SELF_TARGET_REJECTED: AI endpoint cannot target the AetherFlow API server itself"
        );
    }
    let endpoint = af_services::validate_server_url(endpoint)
        .map_err(|error| anyhow::anyhow!("Invalid AI endpoint: {error}"))?;
    if is_self_target_ai_endpoint(&endpoint) {
        anyhow::bail!(
            "AI_SELF_TARGET_REJECTED: AI endpoint cannot target the AetherFlow API server itself"
        );
    }
    if !api_key.trim().is_empty()
        && !endpoint.starts_with("https://")
        && !is_loopback_ai_endpoint(&endpoint)
    {
        anyhow::bail!("Non-loopback AI endpoints carrying an API key must use https://");
    }
    let url = build_versioned_endpoint_url(&endpoint, "chat/completions");
    let mut req = client.post(&url).json(&serde_json::json!({
        "model": model_name.trim(),
        "messages": messages,
    }));
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req.send().await?;
    let status = resp.status();
    let raw_bytes = read_bounded_ai_response_bytes(resp).await?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&raw_bytes);
        anyhow::bail!("openai API error ({}): {}", status, text);
    }
    let val: serde_json::Value = serde_json::from_slice(&raw_bytes)?;
    let content = val
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(content)
}

pub(super) async fn call_anthropic_api(
    endpoint: &str,
    api_key: &str,
    model_name: &str,
    system_prompt: &str,
    history: &[ChatMessage],
    message: &str,
) -> anyhow::Result<String> {
    if is_forbidden_model_alias(model_name) {
        anyhow::bail!(
            "Invalid AI model identifier '{}': provider or locality aliases cannot be sent as inference model IDs",
            model_name.trim()
        );
    }
    let base_raw = if endpoint.trim().is_empty() {
        "https://api.anthropic.com"
    } else {
        endpoint.trim().trim_end_matches('/')
    };
    if is_self_target_ai_endpoint(base_raw) {
        anyhow::bail!(
            "AI_SELF_TARGET_REJECTED: AI endpoint cannot target the AetherFlow API server itself"
        );
    }
    let base = af_services::validate_server_url(base_raw)
        .map_err(|error| anyhow::anyhow!("Invalid AI endpoint: {error}"))?;
    if is_self_target_ai_endpoint(&base) {
        anyhow::bail!(
            "AI_SELF_TARGET_REJECTED: AI endpoint cannot target the AetherFlow API server itself"
        );
    }
    if !api_key.trim().is_empty()
        && !base.starts_with("https://")
        && !is_loopback_ai_endpoint(&base)
    {
        anyhow::bail!("Non-loopback AI endpoints carrying an API key must use https://");
    }
    if base == "https://api.anthropic.com" && api_key.trim().is_empty() {
        anyhow::bail!(
            "anthropic API key not configured. Set it in Settings \u{2192} FlowAI Engine"
        );
    }
    let client = af_services::streaming_http_client_builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()?;

    let mut messages = Vec::new();
    for hm in history {
        let safe_role = sanitize_chat_history_role(&hm.role);
        messages.push(serde_json::json!({ "role": safe_role, "content": hm.text }));
    }
    messages.push(serde_json::json!({ "role": "user", "content": message }));

    let mut body = serde_json::json!({
        "model": model_name.trim(),
        "messages": messages,
        "max_tokens": 4096,
    });
    if !system_prompt.trim().is_empty() {
        body["system"] = serde_json::Value::String(system_prompt.to_string());
    }

    let url = build_versioned_endpoint_url(&base, "messages");
    let mut req = client
        .post(&url)
        .header("anthropic-version", "2023-06-01")
        .json(&body);
    if !api_key.trim().is_empty() {
        req = req.header("x-api-key", api_key);
    }

    let resp = req.send().await?;
    let status = resp.status();
    let raw_bytes = read_bounded_ai_response_bytes(resp).await?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&raw_bytes);
        anyhow::bail!("anthropic API error ({}): {}", status, text);
    }
    let val: serde_json::Value = serde_json::from_slice(&raw_bytes)?;
    let mut out = String::new();
    if let Some(arr) = val.get("content").and_then(|v| v.as_array()) {
        for block in arr {
            if block.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                    out.push_str(t);
                }
            }
        }
    }
    Ok(out)
}

pub(crate) fn clean_json_fence(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(rest) = s.strip_prefix("```json") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix("```") {
        s = rest.to_string();
    }
    if let Some(rest) = s.strip_suffix("```") {
        s = rest.to_string();
    }
    s.trim().to_string()
}

/// One turn on an enabled subscription CLI.
pub(super) async fn call_cli_provider(
    ps: &ProviderSettings,
    provider: CliProvider,
    model: &str,
    system_prompt: &str,
    history: &[ChatMessage],
    message: &str,
) -> Result<String, CliError> {
    if !ps.cli_enabled(provider) {
        return Err(CliError::disabled(provider));
    }
    cli_agents::run_turn(
        &CliRuntime::from_env(),
        CliTurn {
            provider,
            agent: ps.acp_agent(),
            model,
            system_prompt,
            history,
            message,
        },
    )
    .await
}

/// One single-message completion on a local runtime.
async fn call_local_runtime(
    ps: &ProviderSettings,
    runtime: &str,
    system_prompt: &str,
    message: &str,
) -> anyhow::Result<String> {
    let local_model = if !ps.local_model.is_empty() {
        ps.local_model.as_str()
    } else if !is_forbidden_model_alias(&ps.default_model) {
        ps.default_model.as_str()
    } else {
        anyhow::bail!("Local AI model identifier is not configured");
    };
    let (configured, fallback) = match runtime {
        "anthropic-local" => (&ps.anthropic_endpoint, DEFAULT_ANTHROPIC_LOCAL_ENDPOINT),
        "ollama" => (&ps.ollama_endpoint, DEFAULT_OLLAMA_ENDPOINT),
        _ => (&ps.lm_studio_endpoint, DEFAULT_LM_STUDIO_ENDPOINT),
    };
    let endpoint = match configured.trim() {
        "" => fallback,
        endpoint => endpoint,
    };
    if is_self_target_ai_endpoint(endpoint) {
        anyhow::bail!(
            "AI_SELF_TARGET_REJECTED: AI endpoint cannot target the AetherFlow API server itself"
        );
    }
    if runtime == "anthropic-local" {
        call_anthropic_api(endpoint, "", local_model, system_prompt, &[], message).await
    } else {
        call_openai_compatible_api(endpoint, "", local_model, system_prompt, &[], message).await
    }
}

/// A completion on the explicitly selected default provider.
async fn call_default_provider(
    ps: &ProviderSettings,
    system_prompt: &str,
    message: &str,
) -> anyhow::Result<String> {
    let provider = ps.ai_provider.as_str();
    if is_local_provider_id(provider) {
        return call_local_runtime(ps, provider, system_prompt, message).await;
    }
    if let Some(cli) = CliProvider::from_id(provider) {
        let model = cli_default_model(ps, provider);
        return Ok(call_cli_provider(ps, cli, model, system_prompt, &[], message).await?);
    }
    let model = model_for_provider(provider, &ps.default_model);
    match provider {
        "openai" if !ps.openai_api_key.is_empty() => {
            call_openai_compatible_api(
                "https://api.openai.com",
                &ps.openai_api_key,
                model,
                system_prompt,
                &[],
                message,
            )
            .await
        }
        "anthropic" => {
            call_anthropic_api(
                &ps.anthropic_endpoint,
                &ps.anthropic_api_key,
                model,
                system_prompt,
                &[],
                message,
            )
            .await
        }
        "gemini" if !ps.gemini_api_key.is_empty() => {
            call_gemini_api(&ps.gemini_api_key, model, system_prompt, &[], message).await
        }
        _ => anyhow::bail!("{provider} API key not configured"),
    }
}

pub(crate) async fn call_configured_ai(
    ps: &ProviderSettings,
    system_prompt: &str,
    message: &str,
) -> anyhow::Result<String> {
    if !ps.ai_provider.is_empty() {
        return call_default_provider(ps, system_prompt, message).await;
    }
    let provider = resolve_provider(&ps.local_provider, &ps.default_model);
    match provider {
        "openai" if !ps.openai_api_key.is_empty() => {
            call_openai_compatible_api(
                "https://api.openai.com",
                &ps.openai_api_key,
                &ps.default_model,
                system_prompt,
                &[],
                message,
            )
            .await
        }
        "anthropic" if !ps.anthropic_api_key.is_empty() => {
            call_anthropic_api(
                &ps.anthropic_endpoint,
                &ps.anthropic_api_key,
                &ps.default_model,
                system_prompt,
                &[],
                message,
            )
            .await
        }
        "localai" => {
            let runtime = infer_local_runtime(&ps.local_provider, ps);
            call_local_runtime(ps, runtime, system_prompt, message).await
        }
        _ => {
            if !ps.gemini_api_key.is_empty() {
                let model = if is_valid_gemini_model_id(&ps.default_model) {
                    ps.default_model.as_str()
                } else {
                    DEFAULT_GEMINI
                };
                call_gemini_api(&ps.gemini_api_key, model, system_prompt, &[], message).await
            } else if !ps.openai_api_key.is_empty() {
                call_openai_compatible_api(
                    "https://api.openai.com",
                    &ps.openai_api_key,
                    DEFAULT_OPENAI,
                    system_prompt,
                    &[],
                    message,
                )
                .await
            } else if !ps.anthropic_api_key.is_empty() {
                call_anthropic_api(
                    &ps.anthropic_endpoint,
                    &ps.anthropic_api_key,
                    DEFAULT_CLAUDE,
                    system_prompt,
                    &[],
                    message,
                )
                .await
            } else {
                anyhow::bail!("No AI provider API key configured")
            }
        }
    }
}

#[cfg(test)]
mod provider_settings_debug_tests {
    use super::*;

    #[test]
    fn sec05_provider_settings_debug_redacts_api_keys() {
        let settings = ProviderSettings {
            gemini_api_key: "AIzaSyD-gemini-secret-0001".to_string(),
            openai_api_key: "sk-proj-openai-secret-0002".to_string(),
            anthropic_api_key: "sk-ant-api03-anthropic-secret-0003".to_string(),
            anthropic_endpoint: "https://api.anthropic.com".to_string(),
            lm_studio_endpoint: "http://127.0.0.1:1234".to_string(),
            ollama_endpoint: String::new(),
            default_model: "gemini-2.5-flash".to_string(),
            local_provider: "ollama".to_string(),
            local_model: "llama3".to_string(),
            local_model_runtime: "ollama".to_string(),
            system_prompt: "be helpful".to_string(),
            ai_provider: String::new(),
            claude_cli_enabled: false,
            codex_cli_enabled: false,
            gemini_acp_enabled: false,
            gemini_acp_agent: "gemini".to_string(),
        };
        for rendered in [format!("{settings:?}"), format!("{settings:#?}")] {
            for secret in [
                "gemini-secret",
                "openai-secret",
                "anthropic-secret",
                "0001",
                "0003",
            ] {
                assert!(!rendered.contains(secret), "leaked {secret}: {rendered}");
            }
            assert_eq!(rendered.matches("[REDACTED]").count(), 3, "{rendered}");
            assert!(rendered.contains("https://api.anthropic.com"));
            assert!(rendered.contains("gemini-2.5-flash"));
        }
        let empty = ProviderSettings {
            gemini_api_key: String::new(),
            openai_api_key: "  ".to_string(),
            ..settings
        };
        let rendered = format!("{empty:?}");
        assert_eq!(rendered.matches("<unset>").count(), 2, "{rendered}");
        assert_eq!(rendered.matches("[REDACTED]").count(), 1, "{rendered}");
    }
}
