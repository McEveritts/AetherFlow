//! Cleaning free-form CLI output before it reaches administrators, status
//! responses or logs.
//!
//! Known secret formats are not enough: an upstream message can carry an opaque
//! credential with no recognisable prefix. So every long run of token-like
//! characters is removed unless its shape shows it is not a credential.

use once_cell::sync::Lazy;
use std::borrow::Cow;
use std::path::Path;

/// Longest detail returned; the most recent part is kept.
const MAX_DETAIL_CHARS: usize = 600;
/// Longest input examined.
const MAX_INPUT_BYTES: usize = 16 * 1024;
const REDACTED: &str = "[redacted]";

/// Hosts whose documentation URLs CLIs cite in errors.
const DOCUMENTATION_HOSTS: &[&str] = &[
    "ai.google.dev",
    "cloud.google.com",
    "code.claude.com",
    "developers.openai.com",
    "docs.anthropic.com",
    "docs.claude.com",
    "geminicli.com",
    "help.openai.com",
    "platform.claude.com",
    "platform.openai.com",
    "support.anthropic.com",
];

static EMAIL_PATTERN: Lazy<regex::Regex> = Lazy::new(|| {
    regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+")
        .expect("valid email pattern")
});
static ANSI_PATTERN: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("valid ANSI pattern"));
static TOKEN_RUN: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r"[A-Za-z0-9_\-.+/=]{24,}").expect("valid token pattern"));
static MODEL_ID: Lazy<regex::Regex> = Lazy::new(|| {
    regex::Regex::new(r"^(claude|gemini|gpt)(-[a-z0-9.]{1,12}){1,6}$").expect("valid model pattern")
});

/// A documentation URL without a query: `run` follows `https:`.
fn is_documentation_url(run: &str) -> bool {
    let Some(rest) = run.strip_prefix("//") else {
        return false;
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    DOCUMENTATION_HOSTS.contains(&host)
        && path.split(['/', '-', '_', '.']).all(|part| {
            // Short lowercase words and version numbers only.
            (part.len() <= 20 && part.bytes().all(|b| b.is_ascii_lowercase()))
                || (part.len() <= 4 && part.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// Digit-free words joined by separators, such as `session/set_config_option`
/// or `invalid_request_error`. Credentials are not built like this.
fn is_words(run: &str) -> bool {
    run.split(['_', '-', '.', '/'])
        .all(|part| part.len() <= 16 && part.bytes().all(|b| b.is_ascii_alphabetic()))
        && run.contains(['_', '-', '.', '/'])
        && (!run.bytes().any(|b| b.is_ascii_uppercase()) || run.starts_with("AF_"))
}

fn is_safe_run(run: &str, preceding: &str) -> bool {
    // Sentence punctuation is part of the run.
    let run = run.trim_end_matches('.');
    if run.len() < 24 {
        return true;
    }
    if preceding.ends_with("https:") {
        return is_documentation_url(run);
    }
    MODEL_ID.is_match(run)
        || is_words(run)
        // A path that exists on this host names a file, not a credential.
        || (run.starts_with('/') && !run.starts_with("//") && Path::new(run).exists())
}

fn redact_runs(text: &str) -> Cow<'_, str> {
    TOKEN_RUN.replace_all(text, |found: &regex::Captures<'_>| {
        let found = found.get(0).expect("whole match");
        if is_safe_run(found.as_str(), &text[..found.start()]) {
            found.as_str().to_string()
        } else {
            REDACTED.to_string()
        }
    })
}

/// The end of `raw`, starting at a word boundary so no token is cut in half.
fn bounded_tail(raw: &str) -> &str {
    if raw.len() <= MAX_INPUT_BYTES {
        return raw;
    }
    let mut start = raw.len() - MAX_INPUT_BYTES;
    while !raw.is_char_boundary(start) {
        start += 1;
    }
    let tail = &raw[start..];
    tail.find(char::is_whitespace)
        .map_or("", |boundary| &tail[boundary..])
}

/// Characters that could hide inside a token and split it.
fn is_invisible(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(
            c,
            '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}'
        )
}

/// Strip terminal control codes, secrets, email addresses and token-like runs
/// from CLI output, keeping the most recent part.
pub(crate) fn sanitize_detail(raw: &str) -> String {
    let plain = ANSI_PATTERN.replace_all(bounded_tail(raw), "");
    let visible: String = plain.chars().filter(|&c| !is_invisible(c)).collect();
    let redacted = af_services::redact_secrets(&visible);
    let masked = EMAIL_PATTERN.replace_all(&redacted, "[email]");
    let cleaned = redact_runs(&masked);
    let cleaned = cleaned.trim();
    let count = cleaned.chars().count();
    if count <= MAX_DETAIL_CHARS {
        return cleaned.to_string();
    }
    let tail: String = cleaned.chars().skip(count - MAX_DETAIL_CHARS).collect();
    format!("\u{2026}{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_tokens_and_addresses_are_removed() {
        for secret in [
            "q7Hk29LmPz4Rt8VwX1bNc6Yd",
            "0123456789abcdef0123456789abcdef",
            "3f2b8c1e-9a47-4d0e-bb21-7c5e8f90a1d2",
            "dGhpcyBpcyBhbiBvcGFxdWUgdG9rZW4+/w==",
            "abcDEF.ghiJKL.mnoPQRstuVWX",
            "/Zm9vYmFyYmF6cXV4cXV1eDEyMzQ1Njc4OTA",
            "gpt-Xk29LmPz4Rt8VwX1bNc6Yd7Qs",
            "claude-q7hk29lmpz4rt8vwx1bnc6yd",
        ] {
            for text in [
                format!("upstream said {secret} is invalid"),
                format!("token:{secret}"),
                format!("\"{secret}\"."),
                format!("https://example.test/{secret}"),
                format!("https://docs.anthropic.com/{secret}"),
            ] {
                let clean = sanitize_detail(&text);
                assert!(!clean.contains(secret), "{text} -> {clean}");
            }
        }
        // Invisible characters cannot split a token into short pieces.
        let split = "q7Hk29LmPz4R\u{200b}t8VwX1bNc6Yd\u{0}Zz";
        assert!(!sanitize_detail(split).contains("t8VwX1bNc6Yd"));
        assert_eq!(
            sanitize_detail("contact first.last+x@sub.example.org now"),
            "contact [email] now"
        );
    }

    #[test]
    fn diagnostic_text_survives() {
        for text in [
            "session/set_config_option failed: invalid_request_error",
            "The agent does not offer the model claude-haiku-5-5-20260101.",
            "Unknown model gemini-3.5-flash-lite.",
            "See https://docs.anthropic.com/en/docs/claude-code/troubleshooting",
            "Set AF_AI_CLI_MAX_CONCURRENCY",
            "Error: ENOENT, exit status 1",
            "cannot open /usr",
        ] {
            assert_eq!(sanitize_detail(text), text);
        }
        let existing = std::env::current_exe().unwrap();
        let text = format!("EACCES opening {}", existing.display());
        assert_eq!(sanitize_detail(&text), text);
        assert_eq!(
            sanitize_detail("open /var/lib/missing/q7Hk29LmPz4Rt8Vw"),
            "open [redacted]"
        );
    }

    #[test]
    fn detail_is_capped_and_keeps_the_end() {
        let long = format!("{}the end", "word ".repeat(10_000));
        let clean = sanitize_detail(&long);
        assert_eq!(clean.chars().count(), MAX_DETAIL_CHARS + 1);
        assert!(clean.ends_with("the end"));
        // A token cut by the input bound is dropped, not leaked as a suffix.
        let cut = format!("{} tail", "Ab1".repeat(MAX_INPUT_BYTES));
        assert_eq!(sanitize_detail(&cut), "tail");
    }
}
