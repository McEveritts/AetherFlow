//! Pure helpers for connected apps: the redirect-URI rule, the per-app presets and
//! the configuration block shown once after an app is created.
use serde_json::Value;

/// Why the server would refuse a redirect URI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RedirectProblem {
    /// A preset placeholder such as `<provider-name>` is still in the address.
    Placeholder,
    NotAUrl,
    Scheme,
    MissingHost,
    Credentials,
    Fragment,
    InsecureHttp,
}

impl RedirectProblem {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Placeholder => "SettingsOidc.uriPlaceholder",
            Self::NotAUrl => "SettingsOidc.uriNotAUrl",
            Self::Scheme => "SettingsOidc.uriScheme",
            Self::MissingHost => "SettingsOidc.uriMissingHost",
            Self::Credentials => "SettingsOidc.uriCredentials",
            Self::Fragment => "SettingsOidc.uriFragment",
            Self::InsecureHttp => "SettingsOidc.uriInsecureHttp",
        }
    }
}

/// Mirrors `is_safe_redirect_uri` in `af-api`: an absolute `https` address with a
/// host, no user name, password or fragment; `http` only on the loopback host.
/// It additionally refuses unfilled `<…>` placeholders, which would never match.
pub(super) fn redirect_problem(uri: &str) -> Option<RedirectProblem> {
    let uri = uri.trim();
    if uri.contains(['<', '>']) {
        return Some(RedirectProblem::Placeholder);
    }
    let Ok(parsed) = url::Url::parse(uri) else {
        return Some(RedirectProblem::NotAUrl);
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Some(RedirectProblem::Scheme);
    }
    let Some(host) = parsed.host_str().filter(|host| !host.is_empty()) else {
        return Some(RedirectProblem::MissingHost);
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Some(RedirectProblem::Credentials);
    }
    if parsed.fragment().is_some() {
        return Some(RedirectProblem::Fragment);
    }
    let host = host.trim_matches(['[', ']']);
    let loopback = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    (parsed.scheme() == "http" && !loopback).then_some(RedirectProblem::InsecureHttp)
}

/// The non-empty lines of the redirect-URI box, trimmed.
pub(super) fn redirect_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Each refused line with its one-based line number in the box.
pub(super) fn redirect_problems(text: &str) -> Vec<(usize, RedirectProblem)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .filter_map(|(index, line)| redirect_problem(line).map(|problem| (index + 1, problem)))
        .collect()
}

/// Whether a registration can be sent: a name, at least one URI, and no refusals.
pub(super) fn registration_is_valid(name: &str, redirects: &str) -> bool {
    !name.trim().is_empty()
        && !redirect_lines(redirects).is_empty()
        && redirect_problems(redirects).is_empty()
}

/// A starting point for one self-hosted app. Every preset is a confidential client.
#[derive(Clone, Copy, Debug)]
pub(super) struct AppPreset {
    pub id: &'static str,
    /// The product name, which is never translated. Empty for the generic preset.
    pub name: &'static str,
    subdomain: &'static str,
    port: Option<u16>,
    paths: &'static [&'static str],
    /// One line pointing at what to check in the app's own documentation.
    pub hint: &'static str,
    /// Published integration guides show the app may not send PKCE, which
    /// AetherFlow requires from every client.
    pub pkce_risk: bool,
}

const fn preset(
    id: &'static str,
    name: &'static str,
    subdomain: &'static str,
    paths: &'static [&'static str],
    hint: &'static str,
) -> AppPreset {
    AppPreset {
        id,
        name,
        subdomain,
        port: None,
        paths,
        hint,
        pkce_risk: false,
    }
}

const fn without_pkce(mut preset: AppPreset) -> AppPreset {
    preset.pkce_risk = true;
    preset
}

const fn on_port(mut preset: AppPreset, port: u16) -> AppPreset {
    preset.port = Some(port);
    preset
}

pub(super) const PRESETS: [AppPreset; 11] = [
    preset("generic", "", "", &[], "SettingsOidc.hintGeneric"),
    preset(
        "grafana",
        "Grafana",
        "grafana",
        &["/login/generic_oauth"],
        "SettingsOidc.hintGrafana",
    ),
    preset(
        "nextcloud",
        "Nextcloud",
        "nextcloud",
        &["/apps/user_oidc/code"],
        "SettingsOidc.hintNextcloud",
    ),
    preset(
        "immich",
        "Immich",
        "immich",
        &["/auth/login", "/user-settings"],
        "SettingsOidc.hintImmich",
    ),
    without_pkce(preset(
        "portainer",
        "Portainer",
        "portainer",
        &["/"],
        "SettingsOidc.hintPortainer",
    )),
    without_pkce(preset(
        "forgejo",
        "Forgejo/Gitea",
        "git",
        &["/user/oauth2/<source-name>/callback"],
        "SettingsOidc.hintForgejo",
    )),
    without_pkce(preset(
        "outline",
        "Outline",
        "outline",
        &["/auth/oidc.callback"],
        "SettingsOidc.hintOutline",
    )),
    preset(
        "audiobookshelf",
        "Audiobookshelf",
        "audiobookshelf",
        &["/auth/openid/callback", "/auth/openid/mobile-redirect"],
        "SettingsOidc.hintAudiobookshelf",
    ),
    preset(
        "paperless",
        "Paperless-ngx",
        "paperless",
        &["/accounts/oidc/<provider-id>/login/callback/"],
        "SettingsOidc.hintPaperless",
    ),
    on_port(
        preset(
            "proxmox",
            "Proxmox VE",
            "proxmox",
            &[""],
            "SettingsOidc.hintProxmox",
        ),
        8006,
    ),
    preset(
        "jellyfin",
        "Jellyfin SSO plugin",
        "jellyfin",
        &["/sso/OID/redirect/<provider-name>"],
        "SettingsOidc.hintJellyfin",
    ),
];

pub(super) fn find_preset(id: &str) -> AppPreset {
    PRESETS
        .into_iter()
        .find(|preset| preset.id == id)
        .unwrap_or(PRESETS[0])
}

/// The configured base domain in a form that can follow `app.`, if there is one.
pub(super) fn base_domain(settings: &Value) -> Option<String> {
    let domain = settings["baseDomain"]
        .as_str()?
        .trim()
        .trim_start_matches("*.")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    (!domain.is_empty()
        && domain
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '.'))
    .then_some(domain)
}

/// The redirect URIs a preset starts with. Without a base domain the host stays a
/// placeholder that validation asks the operator to replace.
pub(super) fn preset_redirects(preset: AppPreset, base_domain: Option<&str>) -> Vec<String> {
    let host = match base_domain {
        Some(domain) => format!("{}.{domain}", preset.subdomain),
        None => "<host>".to_string(),
    };
    let port = preset
        .port
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    preset
        .paths
        .iter()
        .map(|path| format!("https://{host}{port}{path}"))
        .collect()
}

/// Environment-style lines an operator can paste into an app's configuration.
/// A public client has no secret line.
pub(super) fn config_block(
    issuer: &str,
    discovery_url: &str,
    client_id: &str,
    client_secret: &str,
) -> String {
    [
        ("OIDC_ISSUER", issuer),
        ("OIDC_DISCOVERY_URL", discovery_url),
        ("OIDC_CLIENT_ID", client_id),
        ("OIDC_CLIENT_SECRET", client_secret),
        ("OIDC_SCOPES", "openid profile email"),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(name, value)| format!("{name}={value}"))
    .collect::<Vec<_>>()
    .join("\n")
}
