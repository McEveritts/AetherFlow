//! Shared secret and PII redaction helpers for `af-cli` diagnostics (`af cluster`, `af inspect`).

use once_cell::sync::Lazy;
use regex::Regex;

pub(crate) const REDACTED_MARKER: &str = "[REDACTED]";

static SECRET_KV_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(\b(?:PrivateKey|PresharedKey|X-AF-(?:Link|Grant)-Token|Authorization|inbound_token_hash|token_hash|link_token|grant_token|auth_token|api_token|access_token|refresh_token|credential_id|private_key|secret|password)\b\s*[:=]\s*(?:Bearer\s+)?)\S+",
    )
    .expect("constant secret kv redaction regex")
});

static BEARER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(\bBearer\s+)\S+").expect("constant bearer redaction regex"));

static PAIRING_STRING_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\bafpair1:[A-Za-z0-9_=-]+").expect("constant pairing string redaction regex")
});

static PROVIDER_API_KEY_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b(?:sk-[A-Za-z0-9_-]{16,}|AIza[0-9A-Za-z_-]{20,}|gh[pousr]_[A-Za-z0-9]{20,})")
        .expect("constant provider api key redaction regex")
});

const SYSTEMD_UNIT_SUFFIXES: &[&str] = &[
    ".service", ".socket", ".timer", ".mount", ".target", ".path", ".slice", ".scope",
];

fn is_systemd_template_unit(matched: &str) -> bool {
    let lower = matched.to_ascii_lowercase();
    SYSTEMD_UNIT_SUFFIXES
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

static EMAIL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")
        .expect("constant email redaction regex")
});

static HEX_SECRET_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[0-9a-fA-F]{64,}\b").expect("constant long hex digest redaction regex")
});

static WG_KEY_B64_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"[A-Za-z0-9+/]{43}=").expect("constant wireguard base64 key redaction regex")
});

/// Redacts exact caller-supplied secrets plus known token, API key, pairing string, email,
/// long hex digest, and WireGuard base64 key patterns from diagnostic strings.
pub(crate) fn redact_diagnostic_secrets(input: &str, exact_secrets: &[String]) -> String {
    let mut out = input.to_string();
    for secret in exact_secrets {
        let trimmed = secret.trim();
        if trimmed.len() >= 8 {
            out = out.replace(trimmed, REDACTED_MARKER);
        }
    }
    out = PAIRING_STRING_RE
        .replace_all(&out, REDACTED_MARKER)
        .into_owned();
    out = SECRET_KV_RE
        .replace_all(&out, format!("$1{REDACTED_MARKER}"))
        .into_owned();
    out = BEARER_RE
        .replace_all(&out, format!("$1{REDACTED_MARKER}"))
        .into_owned();
    out = PROVIDER_API_KEY_RE
        .replace_all(&out, REDACTED_MARKER)
        .into_owned();
    out = EMAIL_RE
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let matched = caps.get(0).map_or("", |m| m.as_str());
            if is_systemd_template_unit(matched) {
                matched.to_string()
            } else {
                REDACTED_MARKER.to_string()
            }
        })
        .into_owned();
    out = HEX_SECRET_RE
        .replace_all(&out, REDACTED_MARKER)
        .into_owned();
    out = WG_KEY_B64_RE
        .replace_all(&out, REDACTED_MARKER)
        .into_owned();
    out
}

/// Redacts pattern-matched secrets and emails when no additional exact secrets are tracked.
pub(crate) fn redact_text(input: &str) -> String {
    redact_diagnostic_secrets(input, &[])
}

/// Redacts an optional string slice with the supplied exact secret list.
pub(crate) fn redact_optional(value: Option<&str>, exact_secrets: &[String]) -> Option<String> {
    value.map(|s| redact_diagnostic_secrets(s, exact_secrets))
}
