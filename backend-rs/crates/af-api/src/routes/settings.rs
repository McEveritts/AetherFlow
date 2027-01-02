use super::blueprints_ingress::{
    apply_ingress_vhost_policy, blueprint_sync_failure_response, restore_ingress_config,
    sync_ingress_vhost,
};
use crate::auth::{api_error, AuthUser, PeerPrincipal};
use crate::peers::errors::PeerError;
use af_models::api_settings::{SettingsPayload, SettingsResponse, SettingsSaveResponse};
use af_models::{ai_models, AppIngressConfig};
use axum::extract::Extension;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use chrono::Utc;
use once_cell::sync::Lazy;
use rusqlite::{params, OptionalExtension};
use std::env;

/// The value of an optional text setting, empty when it is absent.
fn text(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or_default()
}

/// What a read answers for a setting that has no stored value.
fn unset_settings() -> SettingsPayload {
    let empty = || Some(String::new());
    SettingsPayload {
        ai_model: empty(),
        local_provider: empty(),
        local_model: empty(),
        system_prompt: empty(),
        language: empty(),
        timezone: empty(),
        update_channel: empty(),
        default_dashboard: empty(),
        setup_completed: Some(false),
        base_domain: empty(),
        gemini_api_key: empty(),
        openai_api_key: empty(),
        lm_studio_endpoint: empty(),
        ollama_endpoint: empty(),
        anthropic_api_key: empty(),
        anthropic_endpoint: empty(),
        ai_provider: empty(),
        claude_cli_enabled: Some(false),
        codex_cli_enabled: Some(false),
        gemini_acp_enabled: Some(false),
        gemini_acp_agent: Some("gemini".to_string()),
        revision: None,
    }
}

/// The settings row as stored: API keys are encrypted and the base domain is
/// not resolved. `None` when there is no row.
fn read_stored_settings(conn: &rusqlite::Connection) -> rusqlite::Result<Option<SettingsPayload>> {
    conn.query_row(
        "SELECT COALESCE(ai_model, 'gemini-4-neon'), COALESCE(system_prompt, ''), COALESCE(language, 'en'), \
         COALESCE(timezone, 'UTC'), COALESCE(update_channel, 'stable'), COALESCE(default_dashboard, 'overview'), \
         COALESCE(setup_completed, 0), COALESCE(base_domain, ''), COALESCE(gemini_api_key, ''), \
         COALESCE(openai_api_key, ''), COALESCE(lm_studio_endpoint, ''), COALESCE(ollama_endpoint, ''), \
         COALESCE(anthropic_api_key, ''), COALESCE(anthropic_endpoint, ''), \
         COALESCE(local_provider, ''), COALESCE(local_model, ''), COALESCE(ai_provider, ''), \
         COALESCE(claude_cli_enabled, 0), COALESCE(codex_cli_enabled, 0), \
         COALESCE(gemini_acp_enabled, 0), COALESCE(gemini_acp_agent, 'gemini'), revision FROM settings WHERE id = 1",
        [],
        |r| {
            // Read as plain values, so a NULL that slipped past COALESCE is an
            // error instead of a missing setting.
            let string = |index: usize| r.get::<_, String>(index).map(Some);
            let flag = |index: usize| r.get::<_, bool>(index).map(Some);
            Ok(SettingsPayload {
                ai_model: string(0)?,
                system_prompt: string(1)?,
                language: string(2)?,
                timezone: string(3)?,
                update_channel: string(4)?,
                default_dashboard: string(5)?,
                setup_completed: flag(6)?,
                base_domain: string(7)?,
                gemini_api_key: string(8)?,
                openai_api_key: string(9)?,
                lm_studio_endpoint: string(10)?,
                ollama_endpoint: string(11)?,
                anthropic_api_key: string(12)?,
                anthropic_endpoint: string(13)?,
                local_provider: string(14)?,
                local_model: string(15)?,
                ai_provider: string(16)?,
                claude_cli_enabled: flag(17)?,
                codex_cli_enabled: flag(18)?,
                gemini_acp_enabled: flag(19)?,
                gemini_acp_agent: string(20)?,
                revision: Some(r.get(21)?),
            })
        },
    )
    .optional()
}

/// Checks the AI provider a save would leave behind. `effective` is `req` over
/// the stored settings; a provider that has to be inferred again is cleared in
/// both. A save that touches none of these settings is not judged by them.
fn check_ai_provider_settings(
    req: &mut SettingsPayload,
    effective: &mut SettingsPayload,
) -> Result<(), Box<Response>> {
    let touched = req.ai_model.is_some()
        || req.ai_provider.is_some()
        || req.claude_cli_enabled.is_some()
        || req.codex_cli_enabled.is_some()
        || req.gemini_acp_enabled.is_some();
    let provider = text(&effective.ai_provider).to_owned();
    if !touched || provider.is_empty() {
        return Ok(());
    }
    let claude = effective.claude_cli_enabled == Some(true);
    let codex = effective.codex_cli_enabled == Some(true);
    let acp = effective.gemini_acp_enabled == Some(true);
    let disabled = match provider.as_str() {
        ai_models::PROVIDER_CLAUDE_CLI => !claude,
        ai_models::PROVIDER_CODEX_CLI => !codex,
        ai_models::PROVIDER_GEMINI_ACP => !acp,
        _ => false,
    };
    if disabled {
        return Err(Box::new(api_error(
            StatusCode::CONFLICT,
            "AI_PROVIDER_DISABLED",
            "Enable this CLI provider before selecting it as the default",
        )));
    }
    let model = text(&effective.ai_model);
    if !ai_models::model_matches_provider(&provider, model) {
        if req.ai_provider.is_none() {
            // An older client changed only the model: infer the provider again.
            req.ai_provider = Some(String::new());
            effective.ai_provider = Some(String::new());
            return Ok(());
        }
        return Err(Box::new(api_error(
            StatusCode::BAD_REQUEST,
            "AI_MODEL_PROVIDER_MISMATCH",
            "The selected model is not offered by the selected provider",
        )));
    }
    if !ai_models::is_valid_model_id(model) {
        return Err(Box::new(api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_AI_SETTINGS",
            "The model identifier contains unsupported characters",
        )));
    }
    Ok(())
}

fn provider_config(settings: &SettingsPayload) -> crate::intelligence::ProviderConfig<'_> {
    let has_key = |key: &Option<String>| !text(key).trim().is_empty();
    crate::intelligence::ProviderConfig {
        gemini_key: has_key(&settings.gemini_api_key),
        openai_key: has_key(&settings.openai_api_key),
        anthropic_key: has_key(&settings.anthropic_api_key),
        anthropic_endpoint: text(&settings.anthropic_endpoint),
        ollama_endpoint: text(&settings.ollama_endpoint),
        lm_studio_endpoint: text(&settings.lm_studio_endpoint),
        ai_model: text(&settings.ai_model),
        local_provider: text(&settings.local_provider),
        ai_provider: text(&settings.ai_provider),
        claude_cli_enabled: settings.claude_cli_enabled == Some(true),
        codex_cli_enabled: settings.codex_cli_enabled == Some(true),
        gemini_acp_enabled: settings.gemini_acp_enabled == Some(true),
        gemini_acp_agent: text(&settings.gemini_acp_agent),
    }
}

pub(super) fn is_masked_secret(raw: &str) -> bool {
    let value = raw.trim();
    value.starts_with("****") || value == af_db::SECRET_MASK
}

pub(super) fn mask_secret(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let dec = match af_db::decrypt_key(raw) {
        Ok(value) if !value.starts_with("enc:v1:") => value,
        _ => return "****".to_string(),
    };
    if dec.chars().count() > 4 {
        let last4: String = dec
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("****{}", last4)
    } else {
        "****".to_string()
    }
}

pub(super) fn redact_settings_for_role(payload: &mut SettingsPayload, role: &str) {
    if role != "admin" {
        for withheld in [
            &mut payload.gemini_api_key,
            &mut payload.openai_api_key,
            &mut payload.anthropic_api_key,
            &mut payload.lm_studio_endpoint,
            &mut payload.ollama_endpoint,
            &mut payload.anthropic_endpoint,
        ] {
            *withheld = Some(String::new());
        }
    }
}

fn settings_response(settings: SettingsPayload, role: &str) -> Response {
    let mut settings = settings.or(unset_settings());
    let anthropic_key = !text(&settings.anthropic_api_key).trim().is_empty()
        || env::var("ANTHROPIC_API_KEY").is_ok_and(|value| !value.trim().is_empty());
    let (configured, permitted) = if role == "admin" {
        let providers = crate::intelligence::configured_ai_providers(&provider_config(&settings));
        (Some(providers), None)
    } else {
        // Describe the account's permissions without exposing installation status,
        // environment values, credentials or endpoints through member settings.
        let mut allowed = vec!["ollama", "lm-studio", "anthropic-local"];
        allowed.extend(
            [
                "gemini",
                "anthropic",
                "openai",
                "claude-cli",
                "codex-cli",
                "gemini-acp",
            ]
            .into_iter()
            .filter(|id| {
                crate::intelligence::member_may_use_provider(
                    id,
                    anthropic_key,
                    text(&settings.anthropic_endpoint),
                )
            }),
        );
        (None, Some(allowed))
    };
    redact_settings_for_role(&mut settings, role);
    let names = |providers: Vec<&str>| providers.into_iter().map(str::to_owned).collect();
    Json(SettingsResponse {
        settings,
        configured_ai_providers: configured.map(names),
        permitted_ai_providers: permitted.map(names),
        ..SettingsResponse::default()
    })
    .into_response()
}

pub(super) async fn get_settings(Extension(user): Extension<AuthUser>) -> Response {
    crate::auth::blocking_response(move || get_settings_for_role(&user.role)).await
}

pub(super) fn get_settings_for_role(role: &str) -> Response {
    let Ok(conn) = af_db::get_read_conn() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Database error",
        );
    };

    let row = read_stored_settings(&conn);
    drop(conn);
    match row {
        Ok(Some(mut payload)) => {
            for key in [
                &mut payload.gemini_api_key,
                &mut payload.openai_api_key,
                &mut payload.anthropic_api_key,
            ] {
                *key = Some(mask_secret(text(key)));
            }
            if text(&payload.base_domain).is_empty() {
                payload.base_domain = Some(af_services::resolve_base_domain());
            }
            settings_response(payload, role)
        }
        Ok(None) => settings_response(SettingsPayload::default(), role),
        Err(error) => {
            tracing::warn!(%error, "Failed to load settings");
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Database error",
            )
        }
    }
}

pub(super) static ADMIN_SETTINGS_WRITE_LOCK: Lazy<std::sync::Arc<tokio::sync::Mutex<()>>> =
    Lazy::new(|| std::sync::Arc::new(tokio::sync::Mutex::new(())));

#[cfg(test)]
pub(super) type BaseDomainSyncPauseHook = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(test)]
pub(super) static BASE_DOMAIN_SYNC_STAGE_HOOK: Lazy<
    std::sync::Mutex<Option<BaseDomainSyncPauseHook>>,
> = Lazy::new(|| std::sync::Mutex::new(None));

/// Saves the settings the request carries and keeps the others.
pub(super) async fn update_settings(
    Extension(user): Extension<AuthUser>,
    peer: Option<Extension<PeerPrincipal>>,
    Json(mut req): Json<SettingsPayload>,
) -> Response {
    if let Err(response) = crate::auth::require_admin(&user) {
        return *response;
    }
    if req
        == (SettingsPayload {
            revision: req.revision,
            ..SettingsPayload::default()
        })
    {
        // Misspelled names would otherwise look like a successful save.
        return api_error(
            StatusCode::BAD_REQUEST,
            "NO_SETTINGS",
            "The request contains no known setting",
        );
    }
    for value in [
        &mut req.ai_model,
        &mut req.local_provider,
        &mut req.local_model,
    ]
    .into_iter()
    .flatten()
    {
        *value = value.trim().to_owned();
    }
    let local_model = text(&req.local_model);
    if !matches!(
        text(&req.local_provider),
        "" | "lm-studio" | "ollama" | "anthropic-local"
    ) || (!local_model.is_empty() && !crate::intelligence::is_valid_local_model_id(local_model))
        || req
            .ai_model
            .as_deref()
            .is_some_and(crate::intelligence::is_forbidden_model_alias)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_AI_SETTINGS",
            "Use a local runtime and an installed model identifier, not a provider alias",
        );
    }
    if let Some(provider) = req.ai_provider.as_mut() {
        *provider = provider.trim().to_owned();
        if !provider.is_empty() && ai_models::provider_info(provider).is_none() {
            return api_error(
                StatusCode::BAD_REQUEST,
                "INVALID_AI_PROVIDER",
                "Unknown AI provider",
            );
        }
    }
    if let Some(agent) = req.gemini_acp_agent.as_mut() {
        *agent = agent.trim().to_owned();
        match agent.as_str() {
            "" => *agent = "gemini".to_owned(),
            "gemini" | "antigravity" => {}
            _ => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_AI_SETTINGS",
                    "geminiAcpAgent must be 'gemini' or 'antigravity'",
                )
            }
        }
    }
    for endpoint in [
        &mut req.lm_studio_endpoint,
        &mut req.ollama_endpoint,
        &mut req.anthropic_endpoint,
    ]
    .into_iter()
    .flatten()
    {
        if !endpoint.trim().is_empty() {
            if crate::intelligence::is_self_target_ai_endpoint(endpoint) {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "AI_SELF_TARGET_REJECTED",
                    "AI endpoint cannot target the AetherFlow API server itself",
                );
            }
            match af_services::validate_server_url(endpoint) {
                Ok(clean) => {
                    if crate::intelligence::is_self_target_ai_endpoint(&clean) {
                        return api_error(
                            StatusCode::BAD_REQUEST,
                            "AI_SELF_TARGET_REJECTED",
                            "AI endpoint cannot target the AetherFlow API server itself",
                        );
                    }
                    *endpoint = clean;
                }
                Err(_) => {
                    return api_error(
                        StatusCode::BAD_REQUEST,
                        "INVALID_ENDPOINT",
                        "Invalid or disallowed AI endpoint URL",
                    )
                }
            }
        } else {
            endpoint.clear();
        }
    }
    fn endpoint_origin_tuple(raw: &str) -> Option<(String, String, u16)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parsed = url::Url::parse(trimmed).ok()?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        let port = parsed.port_or_known_default()?;
        Some((parsed.scheme().to_ascii_lowercase(), host, port))
    }

    fn is_loopback_ai_endpoint_url(raw: &str) -> bool {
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

    if let Some(channel) = req.update_channel.as_mut() {
        if !matches!(channel.as_str(), "nightly" | "experimental") {
            *channel = "stable".to_owned();
        }
    }
    if let Some(domain) = req.base_domain.as_mut() {
        let normalized = af_db::normalize_base_domain(domain);
        if normalized.is_empty() && !domain.trim().is_empty() {
            return api_error(
                StatusCode::BAD_REQUEST,
                "INVALID_DOMAIN",
                "Invalid base domain",
            );
        }
        *domain = normalized;
    }

    // Serialize all PUT /admin/settings writes (including fast-path and blank saves)
    // against in-flight base-domain syncs without requiring the privileged runner for
    // unrelated saves.
    let settings_guard = ADMIN_SETTINGS_WRITE_LOCK.clone().lock_owned().await;

    let Ok(mut conn) = af_db::get_conn() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Database error",
        );
    };

    // Report a stale save before judging it against settings its author never saw.
    // The write transaction repeats this check.
    match revision_is_current(&conn, req.revision) {
        Ok(true) => {}
        Ok(false) => return settings_changed_response(),
        Err(error) => {
            tracing::warn!(%error, "Could not inspect the settings revision");
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SETTINGS_SAVE_FAILED",
                "Settings could not be saved",
            );
        }
    }

    let stored = match read_stored_settings(&conn) {
        Ok(stored) => stored.unwrap_or_else(unset_settings),
        Err(error) => {
            tracing::warn!(%error, "Could not inspect current settings state");
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SETTINGS_SAVE_FAILED",
                "Settings could not be saved",
            );
        }
    };
    let db_prev_base_domain = af_db::normalize_base_domain(text(&stored.base_domain));
    let mut effective = req.clone().or(stored.clone());
    if let Err(response) = check_ai_provider_settings(&mut req, &mut effective) {
        return *response;
    }
    let pending_sync = match af_db::get_pending_base_domain_sync(&conn) {
        Ok(pending) => pending,
        Err(error) => {
            tracing::warn!(%error, "Could not inspect pending base-domain synchronization state");
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SETTINGS_SAVE_FAILED",
                "Settings could not be saved",
            );
        }
    };
    let anthropic_endpoint = |settings: &SettingsPayload| match text(&settings.anthropic_endpoint) {
        endpoint if endpoint.trim().is_empty() => "https://api.anthropic.com".to_owned(),
        endpoint => endpoint.trim().to_owned(),
    };
    let next_anth_endpoint = text(&effective.anthropic_endpoint).trim();
    let supplying_fresh_anth_key = req
        .anthropic_api_key
        .as_deref()
        .is_some_and(|key| !key.trim().is_empty() && !is_masked_secret(key));
    let retaining_anth_key = req
        .anthropic_api_key
        .as_deref()
        .is_none_or(is_masked_secret)
        && !text(&stored.anthropic_api_key).trim().is_empty();
    let will_have_anth_key = supplying_fresh_anth_key || retaining_anth_key;

    if retaining_anth_key
        && endpoint_origin_tuple(&anthropic_endpoint(&stored))
            != endpoint_origin_tuple(&anthropic_endpoint(&effective))
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "ENDPOINT_KEY_REBIND_DENIED",
            "Changing anthropic_endpoint while an API key is stored requires supplying a fresh API key in the same request",
        );
    }
    if will_have_anth_key
        && !next_anth_endpoint.is_empty()
        && !next_anth_endpoint.starts_with("https://")
        && !is_loopback_ai_endpoint_url(next_anth_endpoint)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INSECURE_AI_ENDPOINT",
            "Non-loopback AI endpoints carrying an API key must use https://",
        );
    }

    let env_prev_base_domain = env_fallback_base_domain();
    // GET /auth/settings fills an empty stored base_domain from the environment,
    // so echoing that fallback back when no sync is pending is not a domain edit.
    let echoed_env_fallback = db_prev_base_domain.is_empty()
        && pending_sync.is_none()
        && req
            .base_domain
            .as_deref()
            .is_some_and(|domain| !domain.is_empty() && domain == env_prev_base_domain);
    if echoed_env_fallback {
        req.base_domain = None;
    }
    if req.base_domain.is_none()
        && text(&effective.base_domain).is_empty()
        && !env_prev_base_domain.is_empty()
    {
        effective.base_domain = Some(env_prev_base_domain);
    }

    // Only a save that names the base domain can change or synchronize it.
    let domain_changed = req
        .base_domain
        .as_ref()
        .is_some_and(|domain| *domain != db_prev_base_domain);
    let sync_domain = req
        .base_domain
        .clone()
        .filter(|domain| !domain.is_empty() && (domain_changed || pending_sync.is_some()));
    if let Some(Extension(peer)) = peer {
        let missing_access = if (sync_domain.is_some() || domain_changed)
            && !(peer.access.network.allows_write() && peer.access.marketplace.allows_write())
        {
            Some("Changing or synchronizing the base domain requires write access to Network and Marketplace")
        } else if effective.update_channel != stored.update_channel
            && !peer.access.updates.allows_write()
        {
            Some("Changing the update channel requires write access to Updates")
        } else {
            None
        };
        if let Some(message) = missing_access {
            return PeerError::peer_scope_denied(&peer.local_server, "update_settings", message)
                .into_response();
        }
    }
    let Some(sync_domain) = sync_domain else {
        let saved = (|| -> anyhow::Result<Option<i64>> {
            let transaction =
                conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !revision_is_current(&transaction, req.revision)? {
                return Ok(None);
            }
            persist_settings_in_tx(&transaction, &req)?;
            if req.base_domain.as_deref() == Some("") {
                if let Some(ref pending) = pending_sync {
                    if !db_prev_base_domain.is_empty()
                        && !pending
                            .source_base_domains
                            .iter()
                            .any(|existing| existing == &db_prev_base_domain)
                    {
                        let mut sources = pending.source_base_domains.clone();
                        sources.push(db_prev_base_domain.clone());
                        af_db::set_pending_base_domain_sync(
                            &transaction,
                            &pending.previous_base_domain,
                            &pending.target_base_domain,
                            &sources,
                        )?;
                    }
                } else if !db_prev_base_domain.is_empty() {
                    af_db::set_pending_base_domain_sync(
                        &transaction,
                        &db_prev_base_domain,
                        "",
                        std::slice::from_ref(&db_prev_base_domain),
                    )?;
                }
            }
            let revision = read_settings_revision(&transaction)?;
            transaction.commit()?;
            Ok(Some(revision))
        })();
        let revision = match saved {
            Ok(Some(revision)) => revision,
            Ok(None) => return settings_changed_response(),
            Err(error) => {
                tracing::warn!(%error, "Settings update was rolled back");
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "SETTINGS_SAVE_FAILED",
                    "Settings could not be saved",
                );
            }
        };

        drop(conn);
        af_db::invalidate_ingress_cache();
        af_db::get_base_domain();
        drop(settings_guard);

        return saved_settings_response(effective, revision);
    };

    drop(conn);
    // Keep settings write serialization and lifecycle admission active until host
    // synchronization or rollback finishes, including when the HTTP client disconnects.
    let synchronized = tokio::spawn(async move {
        let _settings_guard = settings_guard;
        af_services::mutators::with_blueprint_admission(async move {
            Ok(synchronize_base_domain_update(req, sync_domain).await)
        })
        .await
    })
    .await;
    let revision = match synchronized {
        Ok(Ok(Ok(revision))) => revision,
        Ok(Ok(Err(failure))) => return base_domain_sync_failure_response(failure),
        Ok(Err(error)) => return blueprint_sync_failure_response(&error),
        Err(error) => return blueprint_sync_failure_response(&anyhow::Error::new(error)),
    };

    saved_settings_response(effective, revision)
}

/// The PUT response: what is stored now, without any API key.
fn saved_settings_response(mut saved: SettingsPayload, revision: i64) -> Response {
    for key in [
        &mut saved.gemini_api_key,
        &mut saved.openai_api_key,
        &mut saved.anthropic_api_key,
    ] {
        *key = Some(String::new());
    }
    saved.revision = Some(revision);
    Json(SettingsSaveResponse {
        message: "Settings saved successfully".to_owned(),
        revision: Some(revision),
        data: Some(saved),
    })
    .into_response()
}

fn read_settings_revision(conn: &rusqlite::Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT revision FROM settings WHERE id = 1", [], |r| {
        r.get(0)
    })
}

/// Whether a save based on `expected` may still be applied. A request without a
/// revision is not checked.
fn revision_is_current(
    conn: &rusqlite::Connection,
    expected: Option<i64>,
) -> rusqlite::Result<bool> {
    match expected {
        Some(expected) => Ok(read_settings_revision(conn)? == expected),
        None => Ok(true),
    }
}

fn settings_changed_response() -> Response {
    api_error(
        StatusCode::CONFLICT,
        "SETTINGS_CHANGED",
        "Settings changed after they were loaded; reload them and apply your changes again",
    )
}

/// Writes the settings `req` carries. An absent one keeps its stored value.
pub(super) fn persist_settings_in_tx(
    transaction: &rusqlite::Connection,
    req: &SettingsPayload,
) -> anyhow::Result<()> {
    let updated = transaction.execute(
        "UPDATE settings SET ai_model = COALESCE(?1, ai_model), \
         system_prompt = COALESCE(?2, system_prompt), \
         language = COALESCE(?3, language), \
         timezone = COALESCE(?4, timezone), \
         update_channel = COALESCE(?5, update_channel), \
         default_dashboard = COALESCE(?6, default_dashboard), \
         setup_completed = COALESCE(?7, setup_completed), \
         base_domain = COALESCE(?8, base_domain), \
         lm_studio_endpoint = COALESCE(?9, lm_studio_endpoint), \
         ollama_endpoint = COALESCE(?10, ollama_endpoint), \
         anthropic_endpoint = COALESCE(?11, anthropic_endpoint), \
         local_provider = COALESCE(?12, local_provider), \
         local_model = COALESCE(?13, local_model), \
         ai_provider = COALESCE(?14, ai_provider), \
         claude_cli_enabled = COALESCE(?15, claude_cli_enabled), \
         codex_cli_enabled = COALESCE(?16, codex_cli_enabled), \
         gemini_acp_enabled = COALESCE(?17, gemini_acp_enabled), \
         gemini_acp_agent = COALESCE(?18, gemini_acp_agent), \
         updated_at = CURRENT_TIMESTAMP WHERE id = 1",
        params![
            req.ai_model,
            req.system_prompt,
            req.language,
            req.timezone,
            req.update_channel,
            req.default_dashboard,
            req.setup_completed,
            req.base_domain,
            req.lm_studio_endpoint,
            req.ollama_endpoint,
            req.anthropic_endpoint,
            req.local_provider,
            req.local_model,
            req.ai_provider,
            req.claude_cli_enabled,
            req.codex_cli_enabled,
            req.gemini_acp_enabled,
            req.gemini_acp_agent,
        ],
    )?;
    anyhow::ensure!(updated == 1, "Settings row is missing");
    for (column, value) in [
        ("gemini_api_key", &req.gemini_api_key),
        ("openai_api_key", &req.openai_api_key),
        ("anthropic_api_key", &req.anthropic_api_key),
    ] {
        if let Some(value) = value.as_deref().filter(|value| !is_masked_secret(value)) {
            let encrypted = if value.is_empty() {
                String::new()
            } else {
                af_db::encrypt_key(value)?
            };
            transaction.execute(
                &format!("UPDATE settings SET {column} = ?1 WHERE id = 1"),
                params![encrypted],
            )?;
        }
    }
    Ok(())
}

pub(super) fn env_fallback_base_domain() -> String {
    env::var("AETHERFLOW_BASE_DOMAIN")
        .or_else(|_| env::var("AETHERFLOW_DOMAIN"))
        .map(|d| af_db::normalize_base_domain(&d))
        .unwrap_or_default()
}

pub(crate) fn is_generated_public_domain(
    app_name: &str,
    public_domain: &str,
    base_domain: &str,
) -> bool {
    let current = af_db::normalize_base_domain(public_domain);
    let expected = af_services::format_app_public_domain(app_name, base_domain);
    !current.is_empty() && !expected.is_empty() && current == expected
}

pub(super) fn should_auto_update_active_domain(
    app_name: &str,
    public_domain: &str,
    source_base_domains: &[String],
    target_base_domain: &str,
) -> bool {
    let trimmed = public_domain.trim();
    if trimmed.is_empty() {
        return true;
    }
    source_base_domains
        .iter()
        .any(|source| is_generated_public_domain(app_name, trimmed, source))
        || is_generated_public_domain(app_name, trimmed, target_base_domain)
}

pub(super) fn should_auto_update_retained_domain(
    app_name: &str,
    public_domain: &str,
    source_base_domains: &[String],
    target_base_domain: &str,
) -> bool {
    let trimmed = public_domain.trim();
    if trimmed.is_empty() {
        return false;
    }
    !is_generated_public_domain(app_name, trimmed, target_base_domain)
        && source_base_domains
            .iter()
            .any(|source| is_generated_public_domain(app_name, trimmed, source))
}

pub(super) struct PlannedActiveIngressUpdate {
    app_name: String,
    internal_domain: String,
    has_blueprint: bool,
    previous_active: Option<AppIngressConfig>,
    next_config: AppIngressConfig,
}

pub(super) struct PlannedRetainedIngressUpdate {
    app_key: String,
    app_name: String,
    has_blueprint: bool,
    next_config: AppIngressConfig,
}

pub(super) enum BaseDomainSyncFailure {
    /// The caller's settings revision is stale; nothing was written.
    SettingsChanged,
    Persistence(anyhow::Error),
    LifecycleBusy(anyhow::Error),
    Phase {
        failed_phase: &'static str,
        partial_commit: bool,
        error: anyhow::Error,
    },
}

pub(super) fn base_domain_sync_failure_response(failure: BaseDomainSyncFailure) -> Response {
    match failure {
        BaseDomainSyncFailure::SettingsChanged => settings_changed_response(),
        BaseDomainSyncFailure::Persistence(error) => {
            tracing::warn!(%error, "Settings update was rolled back");
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SETTINGS_SAVE_FAILED",
                "Settings could not be saved",
            )
        }
        BaseDomainSyncFailure::LifecycleBusy(error) => blueprint_sync_failure_response(&error),
        BaseDomainSyncFailure::Phase {
            failed_phase,
            partial_commit,
            error,
        } => {
            if af_runner::is_lifecycle_busy(&error) {
                return blueprint_sync_failure_response(&error);
            }
            let error_id = uuid::Uuid::new_v4().to_string();
            tracing::error!(
                %error_id,
                failed_phase,
                partial_commit,
                detail = %format!("{error:#}"),
                "base-domain synchronization failed"
            );
            let message = if partial_commit {
                "Base-domain synchronization failed after committing partial changes; retrying with the same base domain is safe once diagnostics are resolved"
            } else {
                "Base-domain synchronization could not be completed; inspect authorized diagnostics before retrying"
            };
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "code": "BLUEPRINT_SYNC_FAILED",
                    "message": message,
                    "error_id": error_id,
                    "failed_phase": failed_phase,
                    "partial_commit": partial_commit,
                    "retryable": true,
                })),
            )
                .into_response()
        }
    }
}

pub(super) fn restore_base_domain_after_sync_failure(
    restore_domain: &str,
    prior_pending: Option<&af_db::PendingBaseDomainSync>,
    target_committed: bool,
) -> anyhow::Result<()> {
    let mut conn = af_db::get_conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE settings SET base_domain = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = 1",
        params![restore_domain],
    )?;
    if !target_committed {
        match prior_pending {
            Some(pending) => af_db::set_pending_base_domain_sync(
                &tx,
                &pending.previous_base_domain,
                &pending.target_base_domain,
                &pending.source_base_domains,
            )?,
            None => af_db::clear_pending_base_domain_sync(&tx)?,
        }
    }
    tx.commit()?;
    drop(conn);
    af_db::invalidate_ingress_cache();
    af_db::get_base_domain();
    Ok(())
}

pub(super) async fn apply_planned_active_ingress_update(
    item: PlannedActiveIngressUpdate,
) -> Result<(), (&'static str, anyhow::Error)> {
    let apply_one = async {
        let save_cfg = item.next_config.clone();
        tokio::task::spawn_blocking(move || af_db::set_app_ingress_config(&save_cfg))
            .await
            .map_err(|error| ("ingress", anyhow::Error::new(error)))?
            .map_err(|error| ("ingress", error))?;

        let mut native_mutated = false;
        if item.has_blueprint {
            match af_services::mutators::apply_blueprint_host_config(
                &item.app_name,
                u16::try_from(item.next_config.listen_port).unwrap_or(0),
            )
            .await
            {
                Ok(summary) => {
                    native_mutated = summary.config_applied;
                }
                Err(error) => {
                    let rollback_app = item.app_name.clone();
                    let rollback_prev = item.previous_active.clone();
                    if let Err(rollback_err) = tokio::task::spawn_blocking(move || {
                        restore_ingress_config(&rollback_app, rollback_prev.as_ref())
                    })
                    .await
                    .map_err(anyhow::Error::new)
                    .and_then(|res| res)
                    {
                        tracing::error!(
                            app = %item.app_name,
                            %rollback_err,
                            "Could not restore ingress row after native config failure"
                        );
                    }
                    return Err(("config", anyhow::Error::msg(error)));
                }
            }
        }

        let vhost_cfg = item.next_config.clone();
        let vhost_internal = item.internal_domain.clone();
        let vhost_result = tokio::task::spawn_blocking(move || {
            apply_ingress_vhost_policy(&vhost_cfg, &vhost_internal)
        })
        .await
        .map_err(anyhow::Error::new)
        .and_then(|res| res);
        if let Err(error) = vhost_result {
            let rollback_app = item.app_name.clone();
            let rollback_prev = item.previous_active.clone();
            let rollback_internal = item.internal_domain.clone();
            if let Err(rollback_err) = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                restore_ingress_config(&rollback_app, rollback_prev.as_ref())?;
                if let Some(previous) = rollback_prev {
                    if let Err(vhost_err) = sync_ingress_vhost(&previous, &rollback_internal) {
                        tracing::error!(
                            app = %rollback_app,
                            %vhost_err,
                            "Could not reapply previous Apache vhost during base-domain rollback"
                        );
                    }
                }
                Ok(())
            })
            .await
            .map_err(anyhow::Error::new)
            .and_then(|res| res)
            {
                tracing::error!(
                    app = %item.app_name,
                    %rollback_err,
                    "Could not restore ingress state after Apache failure"
                );
            }
            if native_mutated {
                return Err(("ingress_partial", error));
            }
            return Err(("ingress", error));
        }
        Ok::<(), (&'static str, anyhow::Error)>(())
    };

    if item.has_blueprint {
        match af_services::mutators::with_blueprint_mutation(&item.app_name, async {
            Ok(apply_one.await)
        })
        .await
        {
            Ok(inner) => inner,
            Err(error) => Err(("preflight", error)),
        }
    } else {
        apply_one.await
    }
}

pub(super) async fn synchronize_base_domain_update(
    req: SettingsPayload,
    norm_domain: String,
) -> Result<i64, BaseDomainSyncFailure> {
    let plan_domain = norm_domain.clone();
    let (
        db_prev_base_domain,
        origin_base_domain,
        prior_pending,
        source_base_domains,
        active_updates,
        retained_updates,
    ) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        af_db::invalidate_ingress_cache();
        let conn = af_db::get_conn()?;
        let db_prev_raw: String = conn
            .query_row(
                "SELECT COALESCE(base_domain, '') FROM settings WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let db_prev = af_db::normalize_base_domain(&db_prev_raw);
        let pending = af_db::get_pending_base_domain_sync(&conn)?;
        drop(conn);

        let env_base = env_fallback_base_domain();
        let origin_base = if let Some(ref pending) = pending {
            if !pending.previous_base_domain.is_empty() {
                pending.previous_base_domain.clone()
            } else if !db_prev.is_empty() && db_prev != plan_domain {
                db_prev.clone()
            } else {
                env_base.clone()
            }
        } else if !db_prev.is_empty() {
            db_prev.clone()
        } else {
            env_base.clone()
        };

        let mut source_base_domains = Vec::new();
        for candidate in [Some(origin_base.as_str()), Some(db_prev.as_str())]
            .into_iter()
            .flatten()
            .chain(
                pending
                    .iter()
                    .flat_map(|item| item.source_base_domains.iter().map(String::as_str)),
            )
            .chain(
                [
                    pending
                        .as_ref()
                        .map(|item| item.target_base_domain.as_str()),
                    if db_prev.is_empty() {
                        Some(env_base.as_str())
                    } else {
                        None
                    },
                ]
                .into_iter()
                .flatten(),
            )
        {
            if !candidate.is_empty()
                && !source_base_domains
                    .iter()
                    .any(|existing| existing == candidate)
            {
                source_base_domains.push(candidate.to_string());
            }
        }

        let now = Utc::now();
        let active_configs = af_db::get_all_app_ingress_configs()?;
        let retained_configs = af_db::get_all_retained_app_ingress_configs()?;
        let packages = af_services::get_packages()?;

        let mut handled_apps = std::collections::HashSet::new();
        let mut retained_apps = std::collections::HashSet::new();
        let mut active_updates = Vec::new();
        let mut retained_updates = Vec::new();

        for cfg in active_configs {
            handled_apps.insert(cfg.app_name.trim().to_ascii_lowercase());
            if !should_auto_update_active_domain(
                &cfg.app_name,
                &cfg.public_domain,
                &source_base_domains,
                &plan_domain,
            ) {
                continue;
            }
            let blueprint = af_services::get_blueprint(&cfg.app_name);
            let listen_port = if cfg.listen_port > 0 {
                cfg.listen_port
            } else {
                let runtime_port =
                    af_services::mutators::get_app_runtime_meta(&cfg.app_name).configured_port;
                if runtime_port > 0 {
                    runtime_port
                } else {
                    blueprint.as_ref().map_or(0, |bp| bp.default_port)
                }
            };
            if listen_port <= 0 {
                continue;
            }
            let was_empty = cfg.public_domain.trim().is_empty();
            let next_public_domain =
                af_services::format_app_public_domain(&cfg.app_name, &plan_domain);
            if next_public_domain.is_empty() {
                continue;
            }
            let internal_domain = blueprint
                .as_ref()
                .map(|bp| bp.internal_domain.trim().to_ascii_lowercase())
                .filter(|domain| !domain.is_empty())
                .unwrap_or_else(|| af_services::resolve_app_internal_domain(&cfg.app_name));
            let next_config = AppIngressConfig {
                app_name: cfg.app_name.clone(),
                public_domain: next_public_domain,
                external_access_enabled: cfg.external_access_enabled,
                listen_port,
                tls_enabled: if was_empty { true } else { cfg.tls_enabled },
                created_at: cfg.created_at,
                updated_at: now,
            };
            active_updates.push(PlannedActiveIngressUpdate {
                app_name: cfg.app_name.clone(),
                internal_domain,
                has_blueprint: blueprint.is_some(),
                previous_active: Some(cfg),
                next_config,
            });
        }

        for (app_key, retained_cfg) in retained_configs {
            retained_apps.insert(app_key.trim().to_ascii_lowercase());
            if !should_auto_update_retained_domain(
                &retained_cfg.app_name,
                &retained_cfg.public_domain,
                &source_base_domains,
                &plan_domain,
            ) {
                continue;
            }
            let next_public_domain =
                af_services::format_app_public_domain(&retained_cfg.app_name, &plan_domain);
            if next_public_domain.is_empty() {
                continue;
            }
            let mut next_config = retained_cfg.clone();
            next_config.public_domain = next_public_domain;
            next_config.updated_at = now;
            retained_updates.push(PlannedRetainedIngressUpdate {
                app_key,
                has_blueprint: af_services::get_blueprint(&retained_cfg.app_name).is_some(),
                app_name: retained_cfg.app_name,
                next_config,
            });
        }

        for p in packages {
            let pkg_key = p.name.trim().to_ascii_lowercase();
            if p.status != "installed"
                || handled_apps.contains(&pkg_key)
                || retained_apps.contains(&pkg_key)
            {
                continue;
            }
            let runtime_port = af_services::mutators::get_app_runtime_meta(&p.name).configured_port;
            let listen_port = if runtime_port > 0 {
                runtime_port
            } else {
                p.default_port
            };
            if listen_port <= 0 {
                continue;
            }
            let pub_dom = af_services::format_app_public_domain(&p.name, &plan_domain);
            if pub_dom.is_empty() {
                continue;
            }
            let blueprint = af_services::get_blueprint(&p.name);
            let internal_domain = blueprint
                .as_ref()
                .map(|bp| bp.internal_domain.trim().to_ascii_lowercase())
                .filter(|domain| !domain.is_empty())
                .unwrap_or_else(|| af_services::resolve_app_internal_domain(&p.name));
            let next_config = AppIngressConfig {
                app_name: p.name.clone(),
                public_domain: pub_dom,
                external_access_enabled: false,
                listen_port,
                tls_enabled: true,
                created_at: now,
                updated_at: now,
            };
            active_updates.push(PlannedActiveIngressUpdate {
                app_name: p.name,
                internal_domain,
                has_blueprint: blueprint.is_some(),
                previous_active: None,
                next_config,
            });
        }

        Ok((
            db_prev,
            origin_base,
            pending,
            source_base_domains,
            active_updates,
            retained_updates,
        ))
    })
    .await
    .map_err(|error| BaseDomainSyncFailure::Phase {
        failed_phase: "preflight",
        partial_commit: false,
        error: anyhow::Error::new(error),
    })?
    .map_err(|error| BaseDomainSyncFailure::Phase {
        failed_phase: "preflight",
        partial_commit: false,
        error,
    })?;

    let prior_partial_commit = prior_pending
        .as_ref()
        .is_some_and(|pending| !pending.target_base_domain.is_empty());

    // Preflight lifecycle reservations for all affected apps before any DB or host write.
    let mut checked_apps = std::collections::HashSet::new();
    let preflight_targets: Vec<(String, bool)> = active_updates
        .iter()
        .map(|item| (item.app_name.clone(), item.has_blueprint))
        .chain(
            retained_updates
                .iter()
                .map(|item| (item.app_name.clone(), item.has_blueprint)),
        )
        .collect();
    for (app_name, has_blueprint) in preflight_targets {
        if !checked_apps.insert(app_name.trim().to_ascii_lowercase()) {
            continue;
        }
        let check = if has_blueprint {
            af_services::mutators::with_blueprint_mutation(&app_name, async { Ok(()) }).await
        } else {
            let check_app = app_name.clone();
            tokio::task::spawn_blocking(move || {
                af_db::check_app_ingress_reservation(&check_app)
                    .map_err(|error| error.context(af_runner::LifecycleBusy))
            })
            .await
            .map_err(anyhow::Error::new)
            .and_then(|res| res)
        };
        if let Err(error) = check {
            if af_runner::is_lifecycle_busy(&error) {
                return Err(BaseDomainSyncFailure::LifecycleBusy(error));
            }
            return Err(BaseDomainSyncFailure::Phase {
                failed_phase: "preflight",
                partial_commit: prior_partial_commit,
                error,
            });
        }
    }

    // Stage settings.base_domain and durable pending sync state so native config
    // mutators and DNS sync observe the target base domain and crashes remain retryable.
    let stage_origin = origin_base_domain.clone();
    let stage_target = norm_domain.clone();
    let mut stage_sources = source_base_domains;
    if !stage_target.is_empty()
        && !stage_sources
            .iter()
            .any(|existing| existing == &stage_target)
    {
        stage_sources.push(stage_target.clone());
    }
    let expected_revision = req.revision;
    let staged = tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
        let mut conn = af_db::get_conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // This is the synchronization's first write, so a stale save stops here.
        // Later writes belong to this save and move the revision themselves.
        if !revision_is_current(&tx, expected_revision)? {
            return Ok(false);
        }
        let updated = tx.execute(
            "UPDATE settings SET base_domain = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = 1",
            params![stage_target],
        )?;
        anyhow::ensure!(updated == 1, "Settings row is missing");
        af_db::set_pending_base_domain_sync(&tx, &stage_origin, &stage_target, &stage_sources)?;
        tx.commit()?;
        drop(conn);
        af_db::invalidate_ingress_cache();
        af_db::get_base_domain();
        Ok(true)
    })
    .await
    .map_err(anyhow::Error::new)
    .and_then(|res| res);
    match staged {
        Ok(true) => {}
        Ok(false) => return Err(BaseDomainSyncFailure::SettingsChanged),
        Err(error) => return Err(BaseDomainSyncFailure::Persistence(error)),
    }

    #[cfg(test)]
    {
        let stage_hook = BASE_DOMAIN_SYNC_STAGE_HOOK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((entered, release)) = stage_hook {
            entered.notify_one();
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(30), release.notified()).await;
        }
    }

    let restore_domain = if prior_pending.as_ref().is_some_and(|pending| {
        !pending.target_base_domain.is_empty()
            && (db_prev_base_domain == norm_domain
                || db_prev_base_domain == pending.target_base_domain)
    }) {
        origin_base_domain.clone()
    } else {
        db_prev_base_domain.clone()
    };

    let mut target_committed = false;
    let mut sync_error: Option<(&'static str, anyhow::Error)> = None;

    for item in active_updates {
        match Box::pin(apply_planned_active_ingress_update(item)).await {
            Ok(()) => {
                target_committed = true;
            }
            Err(("ingress_partial", error)) => {
                target_committed = true;
                sync_error = Some(("ingress", error));
                break;
            }
            Err((phase, error)) => {
                sync_error = Some((phase, error));
                break;
            }
        }
    }

    if sync_error.is_none() {
        if let Err(error) = af_services::mutators::sync_network_dns_providers().await {
            sync_error = Some(("network_dns", anyhow::Error::msg(error)));
        }
    }

    let partial_commit = prior_partial_commit || target_committed;
    if let Some((failed_phase, error)) = sync_error {
        let restore_for_task = restore_domain.clone();
        let restore_pending = prior_pending.clone();
        if let Err(restore_err) = tokio::task::spawn_blocking(move || {
            restore_base_domain_after_sync_failure(
                &restore_for_task,
                restore_pending.as_ref(),
                target_committed,
            )
        })
        .await
        .map_err(anyhow::Error::new)
        .and_then(|res| res)
        {
            tracing::error!(
                %restore_err,
                "Could not restore settings.base_domain after synchronization failure"
            );
        }
        return Err(BaseDomainSyncFailure::Phase {
            failed_phase,
            partial_commit,
            error,
        });
    }

    let finalized = tokio::task::spawn_blocking(move || -> anyhow::Result<i64> {
        let mut conn = af_db::get_conn()?;
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        persist_settings_in_tx(&transaction, &req)?;
        for retained in retained_updates {
            af_db::update_retained_app_ingress_config_in_tx(
                &transaction,
                &retained.app_key,
                &retained.next_config,
            )?;
        }
        af_db::clear_pending_base_domain_sync(&transaction)?;
        let revision = read_settings_revision(&transaction)?;
        transaction.commit()?;
        drop(conn);
        af_db::invalidate_ingress_cache();
        af_db::get_base_domain();
        Ok(revision)
    })
    .await
    .map_err(anyhow::Error::new)
    .and_then(|res| res);
    let revision = match finalized {
        Ok(revision) => revision,
        Err(error) => {
            let restore_for_task = restore_domain.clone();
            let restore_pending = prior_pending.clone();
            let _ = tokio::task::spawn_blocking(move || {
                restore_base_domain_after_sync_failure(
                    &restore_for_task,
                    restore_pending.as_ref(),
                    target_committed,
                )
            })
            .await;
            return Err(BaseDomainSyncFailure::Persistence(error));
        }
    };

    af_services::mutators::trigger_apache_cert_sync().await;
    Ok(revision)
}

#[cfg(test)]
mod settings_contract_tests {
    use super::SettingsPayload;
    use serde_json::{json, Value};

    async fn put(changes: serde_json::Value) -> (u16, serde_json::Value) {
        let mut body = serde_json::json!({
            "aiModel": "gemini-4-argon", "systemPrompt": "", "language": "en",
            "timezone": "UTC", "updateChannel": "stable", "defaultDashboard": "overview",
            "setupCompleted": true, "baseDomain": "", "geminiApiKey": "", "openaiApiKey": "",
            "lmStudioEndpoint": "", "ollamaEndpoint": "", "anthropicApiKey": "",
            "anthropicEndpoint": "",
        });
        for (key, value) in changes.as_object().unwrap() {
            body[key] = value.clone();
        }
        put_only(body).await
    }

    async fn put_only(body: Value) -> (u16, Value) {
        let admin = crate::auth::AuthUser {
            user_id: 1,
            username: "admin".into(),
            role: "admin".into(),
            jti: String::new(),
            plugin_id: None,
            plugin_scopes: Vec::new(),
        };
        let payload = serde_json::from_value(body).unwrap();
        let response =
            super::update_settings(axum::Extension(admin), None, axum::response::Json(payload))
                .await;
        read(response).await
    }

    async fn read(response: axum::response::Response) -> (u16, serde_json::Value) {
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn get(role: &str) -> serde_json::Value {
        let (status, data) = read(super::get_settings_for_role(role)).await;
        assert_eq!(status, 200, "{data}");
        data
    }

    #[tokio::test]
    async fn settings_saves_based_on_a_stale_revision_are_rejected_without_writing() {
        if crate::plugins::tests::run_plugin_test_in_subprocess() {
            return;
        }
        crate::plugins::tests::ensure_shared_test_db();

        let loaded = get("admin").await["revision"].as_i64().unwrap();

        // Two administrators save different fields from the same read.
        let (first, second) = tokio::join!(
            put(serde_json::json!({ "revision": loaded, "language": "fr" })),
            put(serde_json::json!({ "revision": loaded, "timezone": "Europe/Paris" })),
        );
        let ((won, saved), (lost, rejected)) = if first.0 == 200 {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!((won, lost), (200, 409), "{saved} {rejected}");
        assert_eq!(rejected["code"], "SETTINGS_CHANGED", "{rejected}");

        let stored = get("admin").await;
        let current = stored["revision"].as_i64().unwrap();
        assert!(current > loaded, "{stored}");
        assert_eq!(saved["revision"], current, "{saved}");
        assert_eq!(saved["data"]["revision"], current, "{saved}");
        for field in ["language", "timezone"] {
            assert_eq!(stored[field], saved["data"][field], "{stored}");
        }

        // A stale save is reported as such even when it would also fail
        // validation against the settings it never saw.
        let (status, body) = put(serde_json::json!({
            "revision": loaded, "aiProvider": "claude-cli", "aiModel": "opus",
        }))
        .await;
        assert_eq!((status, &body["code"]), (409, &"SETTINGS_CHANGED".into()));

        // The synchronization path checks inside its first write transaction.
        // Its preflight reads installed packages, so keep it off the real host.
        let root = std::env::temp_dir().join(format!("af-settings-rev-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var("AETHERFLOW_FS_ROOT", &root);
        let stale = super::SettingsPayload {
            revision: Some(loaded),
            ..SettingsPayload::default()
        };
        match super::synchronize_base_domain_update(stale, "stale.example.test".into()).await {
            Err(super::BaseDomainSyncFailure::SettingsChanged) => {}
            Err(super::BaseDomainSyncFailure::Phase {
                failed_phase,
                error,
                ..
            }) => panic!("{failed_phase}: {error:#}"),
            Err(_) => panic!("expected a stale-revision rejection"),
            Ok(revision) => panic!("stale synchronization applied as revision {revision}"),
        }
        {
            let conn = af_db::get_conn().unwrap();
            assert!(af_db::get_pending_base_domain_sync(&conn)
                .unwrap()
                .is_none());
        }
        std::fs::remove_dir_all(&root).unwrap();
        let unchanged = get("admin").await;
        assert_eq!(unchanged["revision"], current, "{unchanged}");
        assert_eq!(unchanged["baseDomain"], stored["baseDomain"], "{unchanged}");

        // The current revision saves; a client that sends none is not checked.
        let (status, body) = put(serde_json::json!({
            "revision": current, "language": "de",
        }))
        .await;
        assert_eq!(status, 200, "{body}");
        assert!(body["revision"].as_i64().unwrap() > current, "{body}");
        let (status, body) = put(serde_json::json!({ "language": "es" })).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(get("admin").await["language"], "es");
    }

    #[tokio::test]
    async fn flowai_settings_report_configuration_to_admins_and_only_permissions_to_members() {
        if crate::plugins::tests::run_plugin_test_in_subprocess() {
            return;
        }
        std::env::set_var("GEMINI_API_KEY", "private-fixture-value");
        std::env::remove_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS");
        for role in ["admin", "user"] {
            let response = super::settings_response(SettingsPayload::default(), role);
            let bytes = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            let data: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert!(!data.to_string().contains("private-fixture-value"));
            assert_eq!(data["geminiApiKey"], "");
            if role == "admin" {
                assert!(data["configuredAiProviders"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p == "gemini"));
            } else {
                assert!(data.get("configuredAiProviders").is_none());
                assert_eq!(
                    data["permittedAiProviders"],
                    serde_json::json!(["ollama", "lm-studio", "anthropic-local"])
                );
            }
        }
    }

    /// The stored value behind each API setting, with the API keys decrypted.
    fn stored_settings() -> Value {
        let conn = af_db::get_conn().unwrap();
        let mut stored = serde_json::to_value(super::read_stored_settings(&conn).unwrap()).unwrap();
        for key in ["geminiApiKey", "openaiApiKey", "anthropicApiKey"] {
            let raw = stored[key].as_str().unwrap();
            if !raw.is_empty() {
                stored[key] = af_db::decrypt_key(raw).unwrap().into();
            }
        }
        stored
    }

    /// Every setting, with a value that differs from its default.
    fn configured() -> Value {
        json!({
            "aiModel": "qwen", "localProvider": "ollama", "localModel": "qwen",
            "systemPrompt": "Be brief", "language": "fr", "timezone": "Europe/Paris",
            "updateChannel": "nightly", "defaultDashboard": "services", "setupCompleted": true,
            "geminiApiKey": "example-1111", "openaiApiKey": "example-2222",
            "anthropicApiKey": "example-3333",
            "lmStudioEndpoint": "http://10.0.0.10:1234",
            "ollamaEndpoint": "http://10.0.0.11:11434",
            "anthropicEndpoint": "https://anthropic.example.test",
            "aiProvider": "ollama", "claudeCliEnabled": true, "codexCliEnabled": true,
            "geminiAcpEnabled": true, "geminiAcpAgent": "antigravity",
        })
    }

    async fn seed() -> Value {
        if std::env::var_os("AES_MASTER_KEY").is_none() {
            std::env::set_var("AES_MASTER_KEY", "ci-test-aes-key-exactly-32bytes!");
        }
        af_db::init_aes_key().unwrap();
        crate::plugins::tests::ensure_shared_test_db();
        // Saving a base domain synchronizes the host, so store it directly.
        af_db::get_conn()
            .unwrap()
            .execute(
                "UPDATE settings SET base_domain = 'home.example.test' WHERE id = 1",
                [],
            )
            .unwrap();
        let (status, body) = put_only(configured()).await;
        assert_eq!(status, 200, "{body}");
        stored_settings()
    }

    #[tokio::test]
    async fn settings_bodies_keep_their_wire_format() {
        if crate::plugins::tests::run_plugin_test_in_subprocess() {
            return;
        }
        for name in ["GEMINI_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"] {
            std::env::remove_var(name);
        }
        std::env::remove_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS");
        seed().await;

        let mut admin = get("admin").await;
        let revision = admin["revision"].clone();
        assert!(revision.is_i64(), "{admin}");
        let providers = admin["configuredAiProviders"].take();
        assert!(providers.as_array().unwrap().contains(&json!("ollama")));
        let mut expected = json!({
            "aiModel": "qwen", "localProvider": "ollama", "localModel": "qwen",
            "systemPrompt": "Be brief", "language": "fr", "timezone": "Europe/Paris",
            "updateChannel": "nightly", "defaultDashboard": "services", "setupCompleted": true,
            "baseDomain": "home.example.test", "geminiApiKey": "****1111",
            "openaiApiKey": "****2222", "lmStudioEndpoint": "http://10.0.0.10:1234",
            "ollamaEndpoint": "http://10.0.0.11:11434", "anthropicApiKey": "****3333",
            "anthropicEndpoint": "https://anthropic.example.test", "aiProvider": "ollama",
            "claudeCliEnabled": true, "codexCliEnabled": true, "geminiAcpEnabled": true,
            "geminiAcpAgent": "antigravity", "revision": revision,
            "configuredAiProviders": null,
        });
        assert_eq!(admin, expected);

        // A member sees no key, endpoint or installed provider.
        let member = get("user").await;
        expected
            .as_object_mut()
            .unwrap()
            .remove("configuredAiProviders");
        expected["permittedAiProviders"] = member["permittedAiProviders"].clone();
        assert!(expected["permittedAiProviders"].is_array(), "{member}");
        for withheld in [
            "geminiApiKey",
            "openaiApiKey",
            "anthropicApiKey",
            "lmStudioEndpoint",
            "ollamaEndpoint",
            "anthropicEndpoint",
        ] {
            expected[withheld] = json!("");
        }
        assert_eq!(member, expected);

        // A save answers with every setting and never with a key.
        let mut full = configured();
        full["baseDomain"] = json!("home.example.test");
        full["timezone"] = json!("UTC");
        full["updateChannel"] = json!("unknown");
        let (status, saved) = put_only(full.clone()).await;
        assert_eq!(status, 200, "{saved}");
        full["updateChannel"] = json!("stable");
        for key in ["geminiApiKey", "openaiApiKey", "anthropicApiKey"] {
            full[key] = json!("");
        }
        full["revision"] = get("admin").await["revision"].clone();
        assert_eq!(
            saved,
            json!({
                "message": "Settings saved successfully",
                "revision": full["revision"],
                "data": full,
            })
        );
    }

    #[tokio::test]
    async fn a_partial_save_changes_only_the_settings_it_names() {
        if crate::plugins::tests::run_plugin_test_in_subprocess() {
            return;
        }
        let mut stored = seed().await;
        for (name, value) in [
            ("systemPrompt", json!("Be thorough")),
            ("language", json!("de")),
            ("timezone", json!("UTC")),
            ("updateChannel", json!("experimental")),
            ("defaultDashboard", json!("overview")),
            ("setupCompleted", json!(false)),
            ("aiModel", json!("llama")),
            ("localProvider", json!("lm-studio")),
            ("localModel", json!("")),
            ("geminiApiKey", json!("gemini-key-4444")),
            ("openaiApiKey", json!("")),
            ("lmStudioEndpoint", json!("")),
            ("ollamaEndpoint", json!("http://10.0.0.12:11434")),
            ("claudeCliEnabled", json!(false)),
            ("codexCliEnabled", json!(false)),
            ("geminiAcpEnabled", json!(false)),
            ("geminiAcpAgent", json!("gemini")),
            ("aiProvider", json!("")),
        ] {
            let revision = stored["revision"].as_i64().unwrap();
            let (status, saved) = put_only(json!({"revision": revision, name: value})).await;
            assert_eq!(status, 200, "{name}: {saved}");
            stored[name] = value;
            let current = stored_settings();
            assert!(current["revision"].as_i64() > Some(revision), "{name}");
            stored["revision"] = current["revision"].clone();
            assert_eq!(current, stored, "{name}");

            // The answer describes everything that is stored, not just the change.
            let mut described = stored.clone();
            for key in ["geminiApiKey", "openaiApiKey", "anthropicApiKey"] {
                described[key] = json!("");
            }
            assert_eq!(saved["data"], described, "{name}");
        }

        // `null` and a masked key also mean "unchanged".
        let (status, _) = put_only(json!({
            "language": "es", "timezone": null, "baseDomain": null, "anthropicApiKey": "****3333",
        }))
        .await;
        assert_eq!(status, 200);
        let current = stored_settings();
        stored["language"] = json!("es");
        stored["revision"] = current["revision"].clone();
        assert_eq!(current, stored);
        assert!(
            af_db::get_pending_base_domain_sync(&af_db::get_conn().unwrap())
                .unwrap()
                .is_none()
        );

        // A stored key stays bound to its endpoint even when the save omits it.
        let (status, body) =
            put_only(json!({"anthropicEndpoint": "https://other.example.test"})).await;
        assert_eq!(
            (status, &body["code"]),
            (400, &json!("ENDPOINT_KEY_REBIND_DENIED"))
        );

        // Nothing recognizable is not a successful save.
        for body in [
            json!({}),
            json!({"base_domain": "x.test"}),
            json!({"revision": 1}),
        ] {
            let (status, answer) = put_only(body).await;
            assert_eq!((status, &answer["code"]), (400, &json!("NO_SETTINGS")));
        }
        assert_eq!(stored_settings(), stored);
    }

    #[tokio::test]
    async fn an_unrelated_save_is_not_judged_by_the_stored_ai_provider() {
        if crate::plugins::tests::run_plugin_test_in_subprocess() {
            return;
        }
        seed().await;
        // A provider whose CLI was switched off outside the settings page.
        af_db::get_conn()
            .unwrap()
            .execute(
                "UPDATE settings SET ai_provider = 'claude-cli', claude_cli_enabled = 0 WHERE id = 1",
                [],
            )
            .unwrap();
        let (status, body) = put_only(json!({"language": "it"})).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"]["aiProvider"], "claude-cli");
        let (status, body) = put_only(json!({"aiModel": "opus"})).await;
        assert_eq!(
            (status, &body["code"]),
            (409, &json!("AI_PROVIDER_DISABLED"))
        );
        // An older client that changes only the model has the provider inferred again.
        let (status, body) =
            put_only(json!({"claudeCliEnabled": true, "aiModel": "gemini-4-argon"})).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"]["aiProvider"], "");
        assert_eq!(stored_settings()["aiProvider"], "");
    }

    #[tokio::test]
    async fn echoing_env_fallback_or_partial_save_under_pending_sync_avoids_base_domain_sync() {
        if crate::plugins::tests::run_plugin_test_in_subprocess() {
            return;
        }
        seed().await;
        {
            let conn = af_db::get_conn().unwrap();
            conn.execute("UPDATE settings SET base_domain = '' WHERE id = 1", [])
                .unwrap();
            af_db::clear_pending_base_domain_sync(&conn).unwrap();
        }
        af_db::invalidate_ingress_cache();
        std::env::set_var("AETHERFLOW_BASE_DOMAIN", "env.example.test");
        std::env::set_var("PRIVILEGED_RUNNER_ENABLED", "1");

        // GET fills an empty stored base_domain from the environment; a full-body
        // client echoing that fallback on a timezone save must stay on the fast path
        // and leave settings.base_domain empty.
        let loaded = get("admin").await;
        assert_eq!(loaded["baseDomain"], "env.example.test");
        let (status, body) = put_only(json!({
            "revision": loaded["revision"],
            "timezone": "America/New_York",
            "baseDomain": "env.example.test",
        }))
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"]["timezone"], "America/New_York");
        assert_eq!(body["data"]["baseDomain"], "env.example.test");
        assert_eq!(stored_settings()["timezone"], "America/New_York");
        assert_eq!(stored_settings()["baseDomain"], "");

        // Even while a base-domain sync is pending, a partial save that omits
        // baseDomain must still commit unrelated settings without running sync.
        {
            let conn = af_db::get_conn().unwrap();
            af_db::set_pending_base_domain_sync(
                &conn,
                "",
                "env.example.test",
                &["env.example.test".into()],
            )
            .unwrap();
        }
        let revision = get("admin").await["revision"].clone();
        let (status, body) = put_only(json!({
            "revision": revision,
            "timezone": "America/Chicago",
        }))
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"]["timezone"], "America/Chicago");
        assert_eq!(body["data"]["baseDomain"], "env.example.test");
        assert_eq!(stored_settings()["timezone"], "America/Chicago");

        {
            let conn = af_db::get_conn().unwrap();
            af_db::clear_pending_base_domain_sync(&conn).unwrap();
        }
        std::env::remove_var("AETHERFLOW_BASE_DOMAIN");
        std::env::remove_var("PRIVILEGED_RUNNER_ENABLED");
    }
}
