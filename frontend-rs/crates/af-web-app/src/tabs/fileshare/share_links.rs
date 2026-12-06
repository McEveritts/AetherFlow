//! Public share origin validation, URL construction, and clipboard helpers.
use super::types::ShareRow;
use crate::state::{app, is_valid_public_remote_host, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen_futures::{spawn_local, JsFuture};

fn normalize_remote_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !matches!(parsed.path(), "" | "/")
    {
        return None;
    }
    let host = parsed.host_str()?;
    if !is_valid_public_remote_host(host) {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

pub(crate) fn remote_public_origin(settings: &Value, local_origin: Option<&str>) -> Option<String> {
    let local_norm = local_origin
        .and_then(|origin| url::Url::parse(origin.trim()).ok())
        .map(|parsed| parsed.origin().ascii_serialization());
    let candidate = ["publicOrigin", "public_origin", "publicUrl", "public_url"]
        .iter()
        .find_map(|key| settings[key].as_str().and_then(normalize_remote_origin))
        .or_else(|| {
            ["baseDomain", "base_domain"]
                .iter()
                .find_map(|key| settings[key].as_str())
                .map(|raw| raw.trim().trim_start_matches("*.").to_ascii_lowercase())
                .filter(|domain| is_valid_public_remote_host(domain))
                .and_then(|domain| normalize_remote_origin(&format!("https://{domain}")))
        })?;
    if local_norm
        .as_deref()
        .is_some_and(|local| local.eq_ignore_ascii_case(&candidate))
    {
        return None;
    }
    Some(candidate)
}

fn valid_share_token(token: &str) -> bool {
    token.len() == 43
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(crate) fn share_url_for_server(
    row: &Value,
    is_remote: bool,
    settings: &Value,
    local_origin: Option<&str>,
) -> Option<String> {
    let share: ShareRow = serde_json::from_value(row.clone()).ok()?;
    let raw = share.url.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let target_origin = if is_remote {
        remote_public_origin(settings, local_origin)?
    } else {
        let local = local_origin?.trim();
        url::Url::parse(local).ok()?.origin().ascii_serialization()
    };
    let base = url::Url::parse(&target_origin).ok()?;
    let resolved = base.join(raw).ok()?;
    if resolved.origin() != base.origin()
        || resolved.path() != "/share"
        || resolved.fragment().is_some()
        || !resolved.username().is_empty()
        || resolved.password().is_some()
    {
        return None;
    }
    if is_remote {
        if resolved.scheme() != "https" {
            return None;
        }
        if let Some(local) = local_origin.and_then(|origin| url::Url::parse(origin.trim()).ok()) {
            if resolved.origin() == local.origin() {
                return None;
            }
        }
    }
    let token = resolved
        .query_pairs()
        .find_map(|(key, value)| (key == "token").then(|| value.into_owned()))?;
    valid_share_token(&token).then(|| resolved.to_string())
}

fn browser_origin() -> Option<String> {
    web_sys::window()?.location().origin().ok()
}

pub(crate) fn share_origin_available(context: crate::state::AppContext) -> bool {
    if !context.is_remote() {
        return true;
    }
    if !context.can_read_area(PeerArea::Settings) {
        return false;
    }
    let settings = context.settings.get();
    remote_public_origin(&settings, browser_origin().as_deref()).is_some()
}

pub(crate) fn share_origin_available_untracked(context: crate::state::AppContext) -> bool {
    if !context.is_remote_untracked() {
        return true;
    }
    if !context.can_read_area_untracked(PeerArea::Settings) {
        return false;
    }
    let settings = context.settings.get_untracked();
    remote_public_origin(&settings, browser_origin().as_deref()).is_some()
}

pub(crate) fn share_origin_block_reason(context: crate::state::AppContext) -> Option<String> {
    if share_origin_available(context) {
        return None;
    }
    let server = context
        .active_server_name()
        .unwrap_or_else(|| tt(context, "PeerSwitch.identityBarLabel"));
    Some(tt_with(
        context,
        "PeerSwitch.remoteShareOriginUnavailable",
        &[("server", &server)],
    ))
}

pub(crate) fn share_url_for_context(
    context: crate::state::AppContext,
    row: &Value,
) -> Option<String> {
    let is_remote = context.is_remote();
    if is_remote && !context.can_read_area(PeerArea::Settings) {
        return None;
    }
    let settings = context.settings.get();
    share_url_for_server(row, is_remote, &settings, browser_origin().as_deref())
}

pub(crate) fn share_url_for_context_untracked(
    context: crate::state::AppContext,
    row: &Value,
) -> Option<String> {
    let is_remote = context.is_remote_untracked();
    if is_remote && !context.can_read_area_untracked(PeerArea::Settings) {
        return None;
    }
    let settings = context.settings.get_untracked();
    share_url_for_server(row, is_remote, &settings, browser_origin().as_deref())
}

#[allow(dead_code)]
pub(crate) fn share_url(row: &Value) -> Option<String> {
    share_url_for_context_untracked(app(), row)
}

pub(crate) fn copy_url(url: String) {
    let context = app();
    if let Some(window) = web_sys::window() {
        spawn_local(async move {
            match JsFuture::from(window.navigator().clipboard().write_text(&url)).await {
                Ok(_) => context.toast(tt(context, "Share URL copied"), false),
                Err(_) => context.toast(
                    tt(
                        context,
                        "Clipboard access failed. Select and copy the URL below.",
                    ),
                    true,
                ),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE_TOKEN: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklm0123";

    #[test]
    fn remote_public_origin_validates_authoritative_https_domain_and_blocks_local_fallbacks() {
        assert_eq!(
            remote_public_origin(
                &json!({"baseDomain": "beta.example.com"}),
                Some("https://alpha.example.com")
            )
            .as_deref(),
            Some("https://beta.example.com")
        );
        assert_eq!(
            remote_public_origin(
                &json!({"baseDomain": "*.Beta.Example.COM"}),
                Some("http://127.0.0.1:8080")
            )
            .as_deref(),
            Some("https://beta.example.com")
        );
        assert_eq!(
            remote_public_origin(
                &json!({"publicOrigin": "https://share.peer-b.example.com:8443/"}),
                Some("https://alpha.example.com")
            )
            .as_deref(),
            Some("https://share.peer-b.example.com:8443")
        );
        for invalid in [
            json!({}),
            json!({"baseDomain": ""}),
            json!({"baseDomain": "localhost"}),
            json!({"baseDomain": "peer.localhost"}),
            json!({"baseDomain": "peer.aether.local"}),
            json!({"baseDomain": "peer.local"}),
            json!({"baseDomain": "192.168.1.50"}),
            json!({"baseDomain": "https://beta.example.com"}),
            json!({"baseDomain": "alpha.example.com"}),
            json!({"publicOrigin": "http://beta.example.com"}),
            json!({"publicOrigin": "https://user:pass@beta.example.com"}),
            json!({"publicOrigin": "https://beta.example.com/subpath"}),
            json!({"publicOrigin": "https://alpha.example.com"}),
        ] {
            assert_eq!(
                remote_public_origin(&invalid, Some("https://alpha.example.com")),
                None,
                "invalid remote origin settings must be rejected: {invalid}"
            );
        }
    }

    #[test]
    fn share_url_for_server_keeps_local_origin_and_never_sends_remote_tokens_locally() {
        let relative = json!({
            "id": "s-1",
            "url": format!("/share?token={SAMPLE_TOKEN}")
        });
        // Local server resolves relative share URLs against browser origin.
        assert_eq!(
            share_url_for_server(&relative, false, &json!({}), Some("http://127.0.0.1:8080"))
                .as_deref(),
            Some(format!("http://127.0.0.1:8080/share?token={SAMPLE_TOKEN}").as_str())
        );

        // Remote server with validated baseDomain uses the peer's public HTTPS origin.
        assert_eq!(
            share_url_for_server(
                &relative,
                true,
                &json!({"baseDomain": "peer-b.example.com"}),
                Some("http://127.0.0.1:8080")
            )
            .as_deref(),
            Some(format!("https://peer-b.example.com/share?token={SAMPLE_TOKEN}").as_str())
        );

        // Remote server without a safe remote origin refuses to generate a local link.
        assert_eq!(
            share_url_for_server(&relative, true, &json!({}), Some("http://127.0.0.1:8080")),
            None
        );
        assert_eq!(
            share_url_for_server(
                &relative,
                true,
                &json!({"baseDomain": "peer-b.aether.local"}),
                Some("http://127.0.0.1:8080")
            ),
            None
        );

        // Remote server rejects absolute URL pointing to local or foreign origin.
        let local_spoof = json!({
            "id": "s-2",
            "url": format!("https://alpha.example.com/share?token={SAMPLE_TOKEN}")
        });
        assert_eq!(
            share_url_for_server(
                &local_spoof,
                true,
                &json!({"baseDomain": "peer-b.example.com"}),
                Some("https://alpha.example.com")
            ),
            None
        );

        // Short or malformed tokens are rejected on both local and remote.
        let bad_token = json!({"id": "s-3", "url": "/share?token=short"});
        assert_eq!(
            share_url_for_server(&bad_token, false, &json!({}), Some("http://127.0.0.1:8080")),
            None
        );
        assert_eq!(
            share_url_for_server(
                &bad_token,
                true,
                &json!({"baseDomain": "peer-b.example.com"}),
                Some("http://127.0.0.1:8080")
            ),
            None
        );
    }
}
