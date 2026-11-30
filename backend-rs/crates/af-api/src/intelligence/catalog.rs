//! What FlowAI can use: provider availability, the model catalog and the
//! administrator's provider status.

use super::ai_providers::{
    infer_local_runtime, is_forbidden_model_alias, is_loopback_ai_endpoint,
    is_self_target_ai_endpoint, is_valid_local_model_id, member_may_use_provider,
    model_for_provider, read_bounded_ai_response_bytes, resolve_provider,
    resolve_provider_settings, ProviderSettings, DEFAULT_ANTHROPIC_LOCAL_ENDPOINT,
    DEFAULT_LM_STUDIO_ENDPOINT, DEFAULT_OLLAMA_ENDPOINT, LEGACY_CLOUD_MODELS,
};
use super::cli_agents::{
    self, AcpAgent, CliModel, CliProvider, CliRuntime, CliStatus, CliTool, PROBE_SKIPPED_DETAIL,
};
use crate::auth::{api_error, AuthUser};
use af_models::ai_models::{
    self, ProviderInfo, ProviderKind, PROVIDERS, PROVIDER_ANTHROPIC, PROVIDER_ANTHROPIC_LOCAL,
    PROVIDER_GEMINI, PROVIDER_LM_STUDIO, PROVIDER_OLLAMA, PROVIDER_OPENAI,
};
use axum::extract::{Extension, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use chrono::SecondsFormat;
use futures::StreamExt as _;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
const DISCOVERY_TTL: Duration = Duration::from_secs(60);
const STATUS_TTL: Duration = Duration::from_secs(30);
/// A forced refresh this soon after a probe reuses it, bounding process spawns.
const STATUS_REFRESH_FLOOR: Duration = Duration::from_secs(2);
/// How long an expired discovery result may still be served while it refreshes.
const DISCOVERY_STALE_LIMIT: Duration = Duration::from_secs(600);
const MAX_DISCOVERED_MODELS: usize = 200;

/// The settings that decide which providers are usable. Keys and endpoints are
/// the stored values; environment fallbacks are checked here.
pub(crate) struct ProviderConfig<'a> {
    pub(crate) gemini_key: bool,
    pub(crate) openai_key: bool,
    pub(crate) anthropic_key: bool,
    pub(crate) anthropic_endpoint: &'a str,
    pub(crate) ollama_endpoint: &'a str,
    pub(crate) lm_studio_endpoint: &'a str,
    pub(crate) ai_model: &'a str,
    pub(crate) local_provider: &'a str,
    pub(crate) ai_provider: &'a str,
    pub(crate) claude_cli_enabled: bool,
    pub(crate) codex_cli_enabled: bool,
    pub(crate) gemini_acp_enabled: bool,
    pub(crate) gemini_acp_agent: &'a str,
}

impl ProviderConfig<'_> {
    fn cli_enabled(&self, provider: CliProvider) -> bool {
        match provider {
            CliProvider::Claude => self.claude_cli_enabled,
            CliProvider::Codex => self.codex_cli_enabled,
            CliProvider::GeminiAcp => self.gemini_acp_enabled,
        }
    }

    fn acp_agent(&self) -> AcpAgent {
        AcpAgent::parse(self.gemini_acp_agent).unwrap_or_default()
    }

    /// Whether the settings name this local runtime.
    fn selects_runtime(&self, id: &str) -> bool {
        self.local_provider.trim() == id
            || self.ai_provider == id
            || self.ai_model.trim().split(':').next() == Some(id)
    }
}

/// Where a provider's configuration comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    Key,
    Env,
    Endpoint,
    Cli,
    None,
}

fn from_env(key: &str) -> bool {
    env::var(key).is_ok_and(|value| !value.trim().is_empty())
}

fn provider_source(info: &ProviderInfo, config: &ProviderConfig<'_>, rt: &CliRuntime) -> Source {
    let key_source = |stored: bool, variable: &str| {
        if stored {
            Source::Key
        } else if from_env(variable) {
            Source::Env
        } else {
            Source::None
        }
    };
    let endpoint_source = |stored: &str, variable: Option<&str>| {
        if !stored.trim().is_empty() {
            Source::Endpoint
        } else if variable.is_some_and(from_env) {
            Source::Env
        } else if config.selects_runtime(info.id) {
            Source::Endpoint
        } else {
            Source::None
        }
    };
    match info.id {
        PROVIDER_GEMINI => key_source(config.gemini_key, "GEMINI_API_KEY"),
        PROVIDER_OPENAI => key_source(config.openai_key, "OPENAI_API_KEY"),
        PROVIDER_ANTHROPIC => match key_source(config.anthropic_key, "ANTHROPIC_API_KEY") {
            Source::None if is_loopback_ai_endpoint(config.anthropic_endpoint) => Source::Endpoint,
            source => source,
        },
        PROVIDER_OLLAMA => endpoint_source(config.ollama_endpoint, Some("OLLAMA_ENDPOINT")),
        PROVIDER_LM_STUDIO => {
            endpoint_source(config.lm_studio_endpoint, Some("LM_STUDIO_ENDPOINT"))
        }
        PROVIDER_ANTHROPIC_LOCAL => {
            let custom = match config.anthropic_endpoint.trim().trim_end_matches('/') {
                "https://api.anthropic.com" => "",
                endpoint => endpoint,
            };
            endpoint_source(custom, None)
        }
        id => match CliProvider::from_id(id) {
            Some(cli)
                if rt
                    .resolve(CliTool::for_provider(cli, config.acp_agent()))
                    .is_ok() =>
            {
                Source::Cli
            }
            _ => Source::None,
        },
    }
}

/// The provider ids an administrator can use now. CLI providers count only when
/// enabled and installed.
pub(crate) fn configured_ai_providers(config: &ProviderConfig<'_>) -> Vec<&'static str> {
    let rt = CliRuntime::from_env();
    PROVIDERS
        .iter()
        .filter(|info| {
            CliProvider::from_id(info.id).is_none_or(|cli| config.cli_enabled(cli))
                && provider_source(info, config, &rt) != Source::None
        })
        .map(|info| info.id)
        .collect()
}

/// Owned copy of the stored settings behind a [`ProviderConfig`].
#[derive(Default)]
struct StoredConfig {
    gemini_key: bool,
    openai_key: bool,
    anthropic_key: bool,
    anthropic_endpoint: String,
    ollama_endpoint: String,
    lm_studio_endpoint: String,
    ai_model: String,
    local_provider: String,
    ai_provider: String,
    claude_cli_enabled: bool,
    codex_cli_enabled: bool,
    gemini_acp_enabled: bool,
    gemini_acp_agent: String,
}

impl StoredConfig {
    fn load() -> anyhow::Result<Self> {
        use rusqlite::OptionalExtension as _;
        let conn = af_db::get_read_conn()?;
        let row = conn
            .query_row(
                "SELECT COALESCE(gemini_api_key, '') != '', COALESCE(openai_api_key, '') != '', \
                 COALESCE(anthropic_api_key, '') != '', COALESCE(anthropic_endpoint, ''), \
                 COALESCE(ollama_endpoint, ''), COALESCE(lm_studio_endpoint, ''), \
                 COALESCE(ai_model, ''), COALESCE(local_provider, ''), COALESCE(ai_provider, ''), \
                 COALESCE(claude_cli_enabled, 0), COALESCE(codex_cli_enabled, 0), \
                 COALESCE(gemini_acp_enabled, 0), COALESCE(gemini_acp_agent, 'gemini') \
                 FROM settings WHERE id = 1",
                [],
                |r| {
                    Ok(Self {
                        gemini_key: r.get(0)?,
                        openai_key: r.get(1)?,
                        anthropic_key: r.get(2)?,
                        anthropic_endpoint: r.get(3)?,
                        ollama_endpoint: r.get(4)?,
                        lm_studio_endpoint: r.get(5)?,
                        ai_model: r.get(6)?,
                        local_provider: r.get(7)?,
                        ai_provider: r.get(8)?,
                        claude_cli_enabled: r.get(9)?,
                        codex_cli_enabled: r.get(10)?,
                        gemini_acp_enabled: r.get(11)?,
                        gemini_acp_agent: r.get(12)?,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    fn config(&self) -> ProviderConfig<'_> {
        ProviderConfig {
            gemini_key: self.gemini_key,
            openai_key: self.openai_key,
            anthropic_key: self.anthropic_key,
            anthropic_endpoint: &self.anthropic_endpoint,
            ollama_endpoint: &self.ollama_endpoint,
            lm_studio_endpoint: &self.lm_studio_endpoint,
            ai_model: &self.ai_model,
            local_provider: &self.local_provider,
            ai_provider: &self.ai_provider,
            claude_cli_enabled: self.claude_cli_enabled,
            codex_cli_enabled: self.codex_cli_enabled,
            gemini_acp_enabled: self.gemini_acp_enabled,
            gemini_acp_agent: &self.gemini_acp_agent,
        }
    }
}

/// The endpoint a local runtime is called on.
fn local_endpoint(id: &str, ps: &ProviderSettings) -> String {
    let (configured, fallback) = match id {
        PROVIDER_ANTHROPIC_LOCAL => (&ps.anthropic_endpoint, DEFAULT_ANTHROPIC_LOCAL_ENDPOINT),
        PROVIDER_OLLAMA => (&ps.ollama_endpoint, DEFAULT_OLLAMA_ENDPOINT),
        _ => (&ps.lm_studio_endpoint, DEFAULT_LM_STUDIO_ENDPOINT),
    };
    match configured.trim().trim_end_matches('/') {
        "" => fallback.to_string(),
        // The cloud endpoint is never a local runtime.
        "https://api.anthropic.com" if id == PROVIDER_ANTHROPIC_LOCAL => fallback.to_string(),
        endpoint => endpoint.to_string(),
    }
}

type DiscoveryKey = (String, String);

/// What is known about one provider endpoint.
#[derive(Default)]
struct Discovery {
    /// When it was fetched, and the models; `None` models: unreachable.
    value: Option<(Instant, Option<Vec<String>>)>,
    /// Held while a fetch runs, so only one runs at a time.
    flight: Arc<tokio::sync::Mutex<()>>,
}

static DISCOVERY_CACHE: Lazy<Mutex<HashMap<DiscoveryKey, Discovery>>> = Lazy::new(Mutex::default);

fn parse_discovered(id: &str, body: &serde_json::Value) -> Option<Vec<String>> {
    let (list, keys): (&str, &[&str]) = if id == PROVIDER_OLLAMA {
        ("models", &["name", "model"])
    } else {
        ("data", &["id"])
    };
    let mut models: Vec<String> = Vec::new();
    for entry in body.get(list)?.as_array()? {
        let model = keys
            .iter()
            .find_map(|key| entry.get(key).and_then(|v| v.as_str()));
        if let Some(model) = model.filter(|m| is_valid_local_model_id(m)) {
            if !models.iter().any(|m| m == model) {
                models.push(model.to_string());
            }
        }
        if models.len() == MAX_DISCOVERED_MODELS {
            break;
        }
    }
    Some(models)
}

async fn fetch_local_models(id: &str, endpoint: &str) -> Option<Vec<String>> {
    if is_self_target_ai_endpoint(endpoint) {
        return None;
    }
    let base = af_services::validate_server_url(endpoint).ok()?;
    if is_self_target_ai_endpoint(&base) {
        return None;
    }
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    let path = if id == PROVIDER_OLLAMA {
        "api/tags"
    } else {
        "v1/models"
    };
    let client = af_services::streaming_http_client_builder()
        .timeout(DISCOVERY_TIMEOUT)
        .build()
        .ok()?;
    let mut request = client.get(format!("{base}/{path}"));
    if id == PROVIDER_ANTHROPIC_LOCAL {
        request = request.header("anthropic-version", "2023-06-01");
    }
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = read_bounded_ai_response_bytes(response).await.ok()?;
    parse_discovered(id, &serde_json::from_slice(&bytes).ok()?)
}

/// Fetch and cache one endpoint. The caller holds its flight lock.
async fn refresh_discovery(key: &DiscoveryKey) -> Option<Vec<String>> {
    let models = fetch_local_models(&key.0, &key.1).await;
    let mut cache = DISCOVERY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.entry(key.clone()).or_default().value = Some((Instant::now(), models.clone()));
    models
}

/// The models of a local runtime, or `None` when it cannot be reached.
///
/// Concurrent callers share one fetch per endpoint. An expired result is served
/// while it refreshes in the background; a zero `max_age` waits for a new one.
async fn discover_local_models(id: &str, endpoint: &str, max_age: Duration) -> Option<Vec<String>> {
    let requested = Instant::now();
    let key = (id.to_string(), endpoint.to_string());
    let (cached, flight) = {
        let mut cache = DISCOVERY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, entry| {
            Arc::strong_count(&entry.flight) > 1
                || entry
                    .value
                    .as_ref()
                    .is_some_and(|(at, _)| at.elapsed() < DISCOVERY_STALE_LIMIT)
        });
        let entry = cache.entry(key.clone()).or_default();
        (entry.value.clone(), entry.flight.clone())
    };
    if let Some((at, models)) = cached {
        if at.elapsed() < max_age {
            return models;
        }
        if !max_age.is_zero() && at.elapsed() < DISCOVERY_STALE_LIMIT {
            if let Ok(guard) = flight.try_lock_owned() {
                tokio::spawn(async move {
                    refresh_discovery(&key).await;
                    drop(guard);
                });
            }
            return models;
        }
    }
    let _flight = flight.lock().await;
    {
        // Another caller may have fetched while this one waited.
        let cache = DISCOVERY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, models)) = cache.get(&key).and_then(|entry| entry.value.as_ref()) {
            if *at >= requested {
                return models.clone();
            }
        }
    }
    refresh_discovery(&key).await
}

/// Ollama and LM Studio answer at a fixed address by default, so either one
/// running there needs no setting. Anthropic-compatible runtimes have no common
/// default and must be configured.
fn autodetects(info: &ProviderInfo) -> bool {
    matches!(info.id, PROVIDER_OLLAMA | PROVIDER_LM_STUDIO)
}

/// Whether discovery should run for a local runtime: it is configured, or it
/// may be answering at its default address.
fn probes_runtime(info: &ProviderInfo, source: Source) -> bool {
    info.kind == ProviderKind::Local && (source != Source::None || autodetects(info))
}

/// A runtime found at its default address counts as configured by endpoint.
fn detected_source(
    info: &ProviderInfo,
    source: Source,
    discovered: &HashMap<&'static str, (String, Option<Vec<String>>)>,
) -> Source {
    let answered = discovered
        .get(info.id)
        .is_some_and(|(_, models)| models.is_some());
    if source == Source::None && autodetects(info) && answered {
        Source::Endpoint
    } else {
        source
    }
}

/// Discover the configured local runtimes among `ids` concurrently.
async fn discover_all(
    ids: impl Iterator<Item = &'static str>,
    ps: &ProviderSettings,
    max_age: Duration,
) -> HashMap<&'static str, (String, Option<Vec<String>>)> {
    futures::future::join_all(ids.map(|id| {
        let endpoint = local_endpoint(id, ps);
        async move {
            let models = discover_local_models(id, &endpoint, max_age).await;
            (id, (endpoint, models))
        }
    }))
    .await
    .into_iter()
    .collect()
}

struct CachedStatus {
    at: Instant,
    agent: AcpAgent,
    statuses: Vec<CliStatus>,
    /// False when a probe was skipped and there was no earlier result.
    complete: bool,
}

static CLI_STATUS: Lazy<Mutex<Option<CachedStatus>>> = Lazy::new(Mutex::default);
static CLI_PROBE_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(Default::default);

/// The last probe of one CLI provider, without starting a process.
fn last_cli_status(provider: CliProvider, agent: AcpAgent) -> Option<CliStatus> {
    CLI_STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .statuses
        .iter()
        .find(|s| {
            s.provider == provider && (provider != CliProvider::GeminiAcp || s.agent == agent)
        })
        .cloned()
}

/// Probe every CLI, one probe round at a time.
async fn cli_statuses(rt: &CliRuntime, agent: AcpAgent, refresh: bool) -> Vec<CliStatus> {
    let requested = Instant::now();
    let _single_flight = CLI_PROBE_LOCK.lock().await;
    {
        let cache = CLI_STATUS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.as_ref().filter(|c| c.agent == agent) {
            let age = cached.at.elapsed();
            let fresh = if refresh {
                cached.at >= requested || age < STATUS_REFRESH_FLOOR
            } else if cached.complete {
                age < STATUS_TTL
            } else {
                age < STATUS_REFRESH_FLOOR
            };
            if fresh {
                return cached.statuses.clone();
            }
        }
    }
    // Run no more probes at once than there are free slots, so probes do not
    // make each other look busy.
    let parallel = rt.semaphore.available_permits().max(1);
    let probes = [
        CliProvider::Claude,
        CliProvider::Codex,
        CliProvider::GeminiAcp,
    ]
    .map(|provider| cli_agents::probe(rt, provider, agent));
    let mut statuses: Vec<CliStatus> = futures::stream::iter(probes)
        .buffered(parallel)
        .collect()
        .await;
    let mut complete = true;
    for status in statuses.iter_mut().filter(|s| s.skipped) {
        match last_cli_status(status.provider, agent).filter(|earlier| !earlier.skipped) {
            Some(earlier) => *status = earlier,
            None => complete = false,
        }
    }
    *CLI_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(CachedStatus {
        at: Instant::now(),
        agent,
        statuses: statuses.clone(),
        complete,
    });
    statuses
}

/// The provider and model a chat uses when the request names neither.
fn effective_default(ps: &ProviderSettings) -> (&'static str, String) {
    let local_model = || {
        if !ps.local_model.is_empty() {
            ps.local_model.clone()
        } else if !is_forbidden_model_alias(&ps.default_model) {
            ps.default_model.clone()
        } else {
            String::new()
        }
    };
    if let Some(info) = ai_models::provider_info(&ps.ai_provider) {
        let model = if info.kind == ProviderKind::Local {
            local_model()
        } else {
            model_for_provider(info.id, &ps.default_model).to_string()
        };
        return (info.id, model);
    }
    match resolve_provider(&ps.local_provider, &ps.default_model) {
        "localai" => (infer_local_runtime(&ps.local_provider, ps), local_model()),
        provider => (
            provider,
            model_for_provider(provider, &ps.default_model).to_string(),
        ),
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    id: String,
    label: String,
    default: bool,
    legacy: bool,
    discovered: bool,
}

impl CatalogModel {
    fn new(id: &str, label: &str, discovered: bool) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            default: false,
            legacy: LEGACY_CLOUD_MODELS.contains(&id),
            discovered,
        }
    }
}

/// Mark `default` and add it first when the list does not offer it.
fn mark_default(models: &mut Vec<CatalogModel>, default: &str) {
    if default.is_empty() {
        return;
    }
    if !models.iter().any(|m| m.id == default) {
        let label = ai_models::MODEL_PRESETS
            .iter()
            .find(|p| p.id == default)
            .map_or(default, |p| p.label);
        models.insert(0, CatalogModel::new(default, label, false));
    }
    for model in models {
        model.default = model.id == default;
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CatalogProvider {
    id: &'static str,
    label: &'static str,
    kind: &'static str,
    configured: bool,
    source: Source,
    enabled: bool,
    selectable: bool,
    models: Vec<CatalogModel>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    default_provider: String,
    default_model: String,
    providers: Vec<CatalogProvider>,
}

fn load() -> Result<(StoredConfig, ProviderSettings), Box<Response>> {
    match StoredConfig::load() {
        Ok(stored) => Ok((stored, resolve_provider_settings())),
        Err(error) => {
            tracing::warn!(%error, "Failed to load AI provider settings");
            Err(Box::new(api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Database error",
            )))
        }
    }
}

/// `GET /api/v1/auth/ai/catalog`
pub async fn get_ai_catalog(Extension(user): Extension<AuthUser>) -> Response {
    let (stored, ps) = match load() {
        Ok(loaded) => loaded,
        Err(response) => return *response,
    };
    let config = stored.config();
    let rt = CliRuntime::from_env();
    let is_admin = user.role == "admin";
    let permitted: Vec<(&ProviderInfo, Source)> = PROVIDERS
        .iter()
        .filter(|info| {
            is_admin
                || info.kind == ProviderKind::Local
                || member_may_use_provider(
                    info.id,
                    !ps.anthropic_api_key.trim().is_empty(),
                    &ps.anthropic_endpoint,
                )
        })
        .map(|info| (info, provider_source(info, &config, &rt)))
        .collect();
    let discovered = discover_all(
        permitted
            .iter()
            .filter(|(info, source)| probes_runtime(info, *source))
            .map(|(info, _)| info.id),
        &ps,
        DISCOVERY_TTL,
    )
    .await;
    let permitted: Vec<(&ProviderInfo, Source)> = permitted
        .into_iter()
        .map(|(info, source)| (info, detected_source(info, source, &discovered)))
        .collect();

    let (default_provider, default_model) = effective_default(&ps);
    let providers: Vec<CatalogProvider> = permitted
        .into_iter()
        .map(|(info, source)| {
            let cli = CliProvider::from_id(info.id);
            let enabled = cli.is_none_or(|cli| config.cli_enabled(cli));
            let is_default = info.id == default_provider;
            let mut models: Vec<CatalogModel>;
            let preferred: String;
            if let Some(cli) = cli {
                let status = last_cli_status(cli, config.acp_agent());
                let discovered = status.as_ref().is_some_and(|s| s.models_discovered);
                let offered: Vec<CliModel> =
                    status.map_or_else(|| cli_agents::preset_models(cli), |s| s.models);
                preferred = offered
                    .iter()
                    .find(|m| m.default)
                    .or_else(|| offered.first())
                    .map(|m| m.id.clone())
                    .unwrap_or_default();
                models = offered
                    .iter()
                    .map(|m| CatalogModel::new(&m.id, &m.label, discovered))
                    .collect();
            } else if info.kind == ProviderKind::Local {
                models = discovered
                    .get(info.id)
                    .and_then(|(_, models)| models.as_ref())
                    .into_iter()
                    .flatten()
                    .map(|id| CatalogModel::new(id, id, true))
                    .collect();
                let selected = (config.local_provider == info.id && !ps.local_model.is_empty())
                    .then(|| ps.local_model.clone());
                preferred = selected
                    .or_else(|| models.first().map(|m| m.id.clone()))
                    .unwrap_or_default();
            } else {
                models = ai_models::presets_for(info.id)
                    .map(|p| CatalogModel::new(p.id, p.label, false))
                    .collect();
                preferred = ai_models::default_model_for(info.id)
                    .unwrap_or_default()
                    .to_string();
            }
            mark_default(
                &mut models,
                if is_default {
                    &default_model
                } else {
                    &preferred
                },
            );
            if info.kind == ProviderKind::Cli {
                models.sort_by_key(|m| !m.default);
            }
            let configured = source != Source::None;
            CatalogProvider {
                id: info.id,
                label: info.label,
                kind: info.kind.as_str(),
                configured,
                source,
                enabled,
                selectable: configured && enabled,
                models,
            }
        })
        .collect();

    // A member whose server default is off limits gets a usable one instead.
    let (default_provider, default_model) = if providers.iter().any(|p| p.id == default_provider) {
        (default_provider.to_string(), default_model)
    } else {
        providers
            .iter()
            .find(|p| p.selectable)
            .map(|p| {
                let model = p.models.iter().find(|m| m.default);
                (
                    p.id.to_string(),
                    model.map(|m| m.id.clone()).unwrap_or_default(),
                )
            })
            .unwrap_or_default()
    };
    Json(Catalog {
        default_provider,
        default_model,
        providers,
    })
    .into_response()
}

#[derive(Deserialize, Default)]
pub struct StatusQuery {
    #[serde(default)]
    refresh: String,
}

fn cli_status_json(status: &CliStatus, enabled: bool) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "id": status.provider.id(),
        "kind": ProviderKind::Cli.as_str(),
        "enabled": enabled,
        "installed": status.binary.is_some(),
        "binary": status.binary.as_ref().map(|p| p.to_string_lossy()),
        "version": status.version,
        // Account identifiers are never reported.
        "auth": {
            "state": status.auth.as_str(),
            "method": status.method.map(|method| method.as_str()),
            "account": null,
        },
        "loginCommand": status.login_command,
        "models": status.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        "error": status.error,
        "sandbox": status.sandbox.as_str(),
        "checkedAt": status.checked_at.to_rfc3339_opts(SecondsFormat::Secs, true),
    });
    if status.skipped {
        entry["detail"] = serde_json::json!(PROBE_SKIPPED_DETAIL);
    }
    entry
}

/// `GET /api/v1/admin/ai/providers/status[?refresh=1]`
pub async fn get_ai_providers_status(
    Extension(user): Extension<AuthUser>,
    Query(query): Query<StatusQuery>,
) -> Response {
    if let Err(response) = crate::auth::require_admin(&user) {
        return *response;
    }
    let (stored, ps) = match load() {
        Ok(loaded) => loaded,
        Err(response) => return *response,
    };
    let refresh = matches!(query.refresh.trim(), "1" | "true");
    let config = stored.config();
    let rt = CliRuntime::from_env();
    let sources: Vec<(&ProviderInfo, Source)> = PROVIDERS
        .iter()
        .map(|info| (info, provider_source(info, &config, &rt)))
        .collect();
    let max_age = if refresh { Duration::ZERO } else { STATUS_TTL };
    let (local, cli) = tokio::join!(
        discover_all(
            sources
                .iter()
                .filter(|(info, source)| probes_runtime(info, *source))
                .map(|(info, _)| info.id),
            &ps,
            max_age,
        ),
        cli_statuses(&rt, config.acp_agent(), refresh),
    );
    let sources: Vec<(&ProviderInfo, Source)> = sources
        .into_iter()
        .map(|(info, source)| (info, detected_source(info, source, &local)))
        .collect();
    let providers: Vec<serde_json::Value> = sources
        .into_iter()
        .filter_map(|(info, source)| {
            if let Some(provider) = CliProvider::from_id(info.id) {
                return cli
                    .iter()
                    .find(|s| s.provider == provider)
                    .map(|s| cli_status_json(s, config.cli_enabled(provider)));
            }
            let mut entry = serde_json::json!({
                "id": info.id,
                "kind": info.kind.as_str(),
                "configured": source != Source::None,
                "source": source,
            });
            if info.kind == ProviderKind::Local {
                let found = local.get(info.id);
                // An unconfigured runtime was only tried at its default address.
                if let Some((endpoint, _)) = found.filter(|_| source != Source::None) {
                    entry["endpoint"] = serde_json::json!(endpoint);
                }
                entry["reachable"] =
                    serde_json::json!(found.is_some_and(|(_, models)| models.is_some()));
            }
            Some(entry)
        })
        .collect();
    Json(serde_json::json!({
        "runAs": {
            "user": cli_agents::service_user_name(),
            "home": rt.home.to_string_lossy(),
        },
        "providers": providers,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_runtime_answering_at_its_default_address_counts_as_configured() {
        let info = |id| PROVIDERS.iter().find(|p| p.id == id).unwrap();
        let answered = |id: &'static str, models: Option<Vec<String>>| {
            HashMap::from([(id, ("http://localhost:1".to_string(), models))])
        };
        let up = Some(vec!["llama3".to_string()]);
        for id in [PROVIDER_OLLAMA, PROVIDER_LM_STUDIO] {
            assert!(probes_runtime(info(id), Source::None));
            assert_eq!(
                detected_source(info(id), Source::None, &answered(id, up.clone())),
                Source::Endpoint
            );
            // Unreachable, or reachable with an empty model list, as probed.
            assert_eq!(
                detected_source(info(id), Source::None, &answered(id, None)),
                Source::None
            );
            assert_eq!(
                detected_source(info(id), Source::None, &answered(id, Some(Vec::new()))),
                Source::Endpoint
            );
            assert_eq!(
                detected_source(info(id), Source::Env, &answered(id, None)),
                Source::Env
            );
        }
        let anthropic_local = info(PROVIDER_ANTHROPIC_LOCAL);
        assert!(!probes_runtime(anthropic_local, Source::None));
        assert_eq!(
            detected_source(
                anthropic_local,
                Source::None,
                &answered(PROVIDER_ANTHROPIC_LOCAL, up)
            ),
            Source::None
        );
        assert!(!probes_runtime(info(PROVIDER_GEMINI), Source::None));
    }

    #[tokio::test]
    async fn discovery_runs_once_per_endpoint_and_serves_stale_while_refreshing() {
        if crate::plugins::tests::run_plugin_test_in_subprocess() {
            return;
        }
        const DELAY: Duration = Duration::from_millis(400);
        let fetches = Arc::new(AtomicUsize::new(0));
        let counter = fetches.clone();
        let app = axum::Router::new().route(
            "/api/tags",
            axum::routing::get(move || {
                let number = counter.fetch_add(1, Ordering::SeqCst) + 1;
                async move {
                    tokio::time::sleep(DELAY).await;
                    Json(serde_json::json!({ "models": [{ "name": format!("model:{number}") }] }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let discover = |max_age| discover_local_models(PROVIDER_OLLAMA, &endpoint, max_age);
        let all = |max_age| futures::future::join_all((0..8).map(move |_| discover(max_age)));
        let named = |n: usize| Some(vec![format!("model:{n}")]);
        let hour = Duration::from_secs(3600);

        // Concurrent first callers share one fetch.
        assert!(all(hour).await.iter().all(|found| *found == named(1)));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        // Expired results are served at once while one refresh runs.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = Instant::now();
        let stale = all(Duration::from_millis(10)).await;
        assert!(started.elapsed() < DELAY, "{:?}", started.elapsed());
        assert!(stale.iter().all(|found| *found == named(1)));
        tokio::time::sleep(DELAY * 2).await;
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
        assert_eq!(discover(hour).await, named(2));

        // A forced refresh waits for new results, shared between callers.
        let forced = all(Duration::ZERO).await;
        assert!(forced.iter().all(|found| *found == named(3)), "{forced:?}");
        assert_eq!(fetches.load(Ordering::SeqCst), 3);
        server.abort();
    }

    #[test]
    fn discovered_models_are_parsed_per_runtime_and_filtered() {
        let ollama = serde_json::json!({ "models": [
            { "name": "llama3:8b" }, { "model": "qwen2.5:14b" }, { "name": "llama3:8b" },
            { "name": "bad model" }, { "name": "ollama" }, {}
        ]});
        assert_eq!(
            parse_discovered("ollama", &ollama).unwrap(),
            ["llama3:8b", "qwen2.5:14b"]
        );
        let openai = serde_json::json!({ "data": [{ "id": "org/model@q4" }] });
        assert_eq!(
            parse_discovered("lm-studio", &openai).unwrap(),
            ["org/model@q4"]
        );
        assert!(parse_discovered("lm-studio", &serde_json::json!({})).is_none());
    }

    #[test]
    fn default_model_is_marked_once_and_added_when_missing() {
        let mut models = vec![CatalogModel::new("gemini-4-argon", "Gemini 4 Argon", false)];
        mark_default(&mut models, "gemini-2.5-pro");
        assert_eq!(models[0].id, "gemini-2.5-pro");
        assert!(models[0].default && models[0].legacy);
        assert_eq!(models.iter().filter(|m| m.default).count(), 1);
    }
}
