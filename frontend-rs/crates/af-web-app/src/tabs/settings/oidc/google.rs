//! Pure state parsing and validation helpers for Settings → Single sign-on → Google sign-in.
use super::issuer_unavailable;
use super::presets::redirect_problem;
use serde_json::Value;

pub(super) const MAX_CLIENT_ID_BYTES: usize = 512;
pub(super) const MAX_CLIENT_SECRET_BYTES: usize = 2048;
pub(super) const MAX_REDIRECT_URI_BYTES: usize = 2048;
pub(super) const MAX_ALLOWLIST_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GoogleLoginSource {
    None,
    Env,
    Database,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GoogleLoginSnapshot {
    pub configured: bool,
    pub source: GoogleLoginSource,
    pub redirect_uri: String,
    pub client_id: String,
    pub has_client_secret: bool,
    pub allowed_emails: String,
    pub allowed_domains: String,
    pub env_configured: bool,
}

impl GoogleLoginSnapshot {
    pub(super) fn empty() -> Self {
        Self {
            configured: false,
            source: GoogleLoginSource::None,
            redirect_uri: String::new(),
            client_id: String::new(),
            has_client_secret: false,
            allowed_emails: String::new(),
            allowed_domains: String::new(),
            env_configured: false,
        }
    }

    pub(super) fn from_google_login(google: &Value) -> Self {
        let configured = google["configured"].as_bool().unwrap_or(false);
        let source = match google["source"].as_str() {
            Some("database") => GoogleLoginSource::Database,
            Some("env") => GoogleLoginSource::Env,
            Some("none") => GoogleLoginSource::None,
            _ => {
                if configured {
                    GoogleLoginSource::Env
                } else {
                    GoogleLoginSource::None
                }
            }
        };
        let redirect_uri = google["redirectUri"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let client_id = google["clientId"].as_str().unwrap_or_default().to_string();
        let has_client_secret = google["hasClientSecret"].as_bool().unwrap_or(false);
        let allowed_emails = google["allowedEmails"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let allowed_domains = google["allowedDomains"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let env_configured = google["envConfigured"]
            .as_bool()
            .unwrap_or(source == GoogleLoginSource::Env);
        Self {
            configured,
            source,
            redirect_uri,
            client_id,
            has_client_secret,
            allowed_emails,
            allowed_domains,
            env_configured,
        }
    }

    pub(super) fn from_provider(provider: &Value) -> Self {
        Self::from_google_login(&provider["googleLogin"])
    }

    /// Form field defaults for the editable database-backed form.
    /// Environment-sourced values stay out of the editable inputs so env secrets/IDs are
    /// never leaked and clearing/discarding resets cleanly.
    pub(super) fn editable_defaults(&self) -> (&str, &str, &str, &str) {
        match self.source {
            GoogleLoginSource::Database => (
                &self.client_id,
                &self.redirect_uri,
                &self.allowed_emails,
                &self.allowed_domains,
            ),
            GoogleLoginSource::Env | GoogleLoginSource::None => ("", "", "", ""),
        }
    }
}

pub(super) fn suggested_google_redirect_uri(provider: &Value) -> Option<String> {
    if issuer_unavailable(provider) {
        return None;
    }
    let issuer = provider["issuer"].as_str()?.trim().trim_end_matches('/');
    if issuer.is_empty() {
        return None;
    }
    Some(format!("{issuer}/api/v1/public/auth/google/callback"))
}

pub(super) fn google_client_id_problem(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some("SettingsOidc.googleClientIdRequired");
    }
    if trimmed.len() > MAX_CLIENT_ID_BYTES {
        return Some("SettingsOidc.googleClientIdTooLong");
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Some("SettingsOidc.googleClientIdInvalid");
    }
    None
}

pub(super) fn google_secret_problem(raw: &str, has_saved_secret: bool) -> Option<&'static str> {
    if raw.is_empty() {
        return (!has_saved_secret).then_some("SettingsOidc.googleSecretRequired");
    }
    if raw.trim().is_empty() {
        return Some("SettingsOidc.googleSecretWhitespace");
    }
    if raw.len() > MAX_CLIENT_SECRET_BYTES {
        return Some("SettingsOidc.googleSecretTooLong");
    }
    if raw.chars().any(char::is_control) {
        return Some("SettingsOidc.googleSecretInvalid");
    }
    if raw.starts_with("enc:v1:") {
        return Some("SettingsOidc.googleSecretEncrypted");
    }
    None
}

pub(super) fn google_redirect_problem(raw: &str) -> Option<&'static str> {
    if raw.is_empty() {
        return Some("SettingsOidc.googleRedirectRequired");
    }
    if raw.len() > MAX_REDIRECT_URI_BYTES {
        return Some("SettingsOidc.googleRedirectTooLong");
    }
    if raw.trim() != raw || raw.chars().any(char::is_control) {
        return Some("SettingsOidc.googleRedirectWhitespace");
    }
    redirect_problem(raw).map(|problem| problem.key())
}

fn is_valid_rfc_domain(domain: &str) -> bool {
    if domain.is_empty()
        || domain.len() > 253
        || domain.starts_with('.')
        || domain.ends_with('.')
        || !domain.contains('.')
        || domain
            .bytes()
            .any(|b| matches!(b, b'@' | b':' | b'/' | b'\\' | b'?' | b'#' | b'*'))
    {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

fn has_disallowed_list_controls(raw: &str) -> bool {
    raw.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

pub(super) fn google_allowed_emails_problem(raw: &str) -> Option<&'static str> {
    if raw.len() > MAX_ALLOWLIST_BYTES {
        return Some("SettingsOidc.googleListTooLong");
    }
    if has_disallowed_list_controls(raw) {
        return Some("SettingsOidc.googleAllowedEmailsInvalid");
    }
    for item in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|item| !item.is_empty())
    {
        let lower = item.to_ascii_lowercase();
        let Some((local, domain)) = lower.split_once('@') else {
            return Some("SettingsOidc.googleAllowedEmailsInvalid");
        };
        if local.is_empty()
            || local.len() > 64
            || local.contains('@')
            || local.chars().any(|c| c.is_control() || c.is_whitespace())
            || domain.contains('@')
            || !is_valid_rfc_domain(domain)
        {
            return Some("SettingsOidc.googleAllowedEmailsInvalid");
        }
    }
    None
}

pub(super) fn google_allowed_domains_problem(raw: &str) -> Option<&'static str> {
    if raw.len() > MAX_ALLOWLIST_BYTES {
        return Some("SettingsOidc.googleListTooLong");
    }
    if has_disallowed_list_controls(raw) {
        return Some("SettingsOidc.googleAllowedDomainsInvalid");
    }
    for item in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|item| !item.is_empty())
    {
        let lower = item.to_ascii_lowercase();
        if !is_valid_rfc_domain(&lower) {
            return Some("SettingsOidc.googleAllowedDomainsInvalid");
        }
    }
    None
}

pub(super) fn google_form_dirty(
    snapshot: &GoogleLoginSnapshot,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    allowed_emails: &str,
    allowed_domains: &str,
) -> bool {
    let (base_id, base_redirect, base_emails, base_domains) = snapshot.editable_defaults();
    !client_secret.is_empty()
        || client_id != base_id
        || redirect_uri != base_redirect
        || allowed_emails != base_emails
        || allowed_domains != base_domains
}

pub(super) fn google_form_valid(
    snapshot: &GoogleLoginSnapshot,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    allowed_emails: &str,
    allowed_domains: &str,
) -> bool {
    let has_saved_secret =
        snapshot.source == GoogleLoginSource::Database && snapshot.has_client_secret;
    google_client_id_problem(client_id).is_none()
        && google_secret_problem(client_secret, has_saved_secret).is_none()
        && google_redirect_problem(redirect_uri).is_none()
        && google_allowed_emails_problem(allowed_emails).is_none()
        && google_allowed_domains_problem(allowed_domains).is_none()
}
