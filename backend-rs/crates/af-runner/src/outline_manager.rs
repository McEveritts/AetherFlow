//! On-demand read of the root-only Outline Manager connection config.
//!
//! The Outline VPN installer writes `{"apiUrl":…,"certSha256":…}` to a
//! root-only file. The unprivileged API asks the runner for it so the Services
//! page can hand an administrator the exact text Outline Manager's
//! "Set up Outline anywhere" step expects. The runner returns only a
//! re-serialized, strictly validated copy, never arbitrary file contents.

use crate::*;

pub(crate) const OUTLINE_MANAGER_CONFIG_PATH: &str = "/etc/outlinevpn/manager-config.json";
pub const OUTLINE_MANAGER_CONFIG_MISSING: &str = "OUTLINE_MANAGER_CONFIG_MISSING";
pub const OUTLINE_MANAGER_CONFIG_INVALID: &str = "OUTLINE_MANAGER_CONFIG_INVALID";
const MAX_OUTLINE_MANAGER_CONFIG_BYTES: usize = 4096;

static OUTLINE_API_URL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^https://(\[[0-9A-Fa-f:.]{2,45}\]|[A-Za-z0-9](?:[A-Za-z0-9.-]{0,251}[A-Za-z0-9])?):([0-9]{1,5})(/[A-Za-z0-9_-]{16,64})$")
        .expect("valid Outline API URL pattern")
});
static OUTLINE_CERT_SHA256: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[0-9A-Fa-f]{64}$").expect("valid fingerprint pattern"));

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ParsedOutlineManagerConfig {
    pub(crate) port: u16,
    pub(crate) api_prefix: String,
    pub(crate) cert_sha256: [u8; 32],
}

impl std::fmt::Debug for ParsedOutlineManagerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedOutlineManagerConfig")
            .field("port", &self.port)
            .field("api_prefix", &"<redacted>")
            .field("cert_sha256", &"<redacted>")
            .finish()
    }
}

pub(crate) fn parse_outline_manager_config(
    raw: &str,
) -> Result<ParsedOutlineManagerConfig, &'static str> {
    if raw.len() > MAX_OUTLINE_MANAGER_CONFIG_BYTES {
        return Err(OUTLINE_MANAGER_CONFIG_INVALID);
    }
    let value: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|_| OUTLINE_MANAGER_CONFIG_INVALID)?;
    let object = value.as_object().ok_or(OUTLINE_MANAGER_CONFIG_INVALID)?;
    let field = |name: &str| object.get(name).and_then(serde_json::Value::as_str);
    let (Some(api_url), Some(cert)) = (field("apiUrl"), field("certSha256")) else {
        return Err(OUTLINE_MANAGER_CONFIG_INVALID);
    };
    let captures = OUTLINE_API_URL
        .captures(api_url)
        .ok_or(OUTLINE_MANAGER_CONFIG_INVALID)?;
    let port = captures
        .get(2)
        .and_then(|m| m.as_str().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .ok_or(OUTLINE_MANAGER_CONFIG_INVALID)?;
    let api_prefix = captures
        .get(3)
        .map(|m| m.as_str().to_string())
        .ok_or(OUTLINE_MANAGER_CONFIG_INVALID)?;
    if !OUTLINE_CERT_SHA256.is_match(cert) {
        return Err(OUTLINE_MANAGER_CONFIG_INVALID);
    }
    let decoded = hex::decode(cert).map_err(|_| OUTLINE_MANAGER_CONFIG_INVALID)?;
    let cert_sha256: [u8; 32] = decoded
        .try_into()
        .map_err(|_| OUTLINE_MANAGER_CONFIG_INVALID)?;
    Ok(ParsedOutlineManagerConfig {
        port,
        api_prefix,
        cert_sha256,
    })
}

pub(crate) fn read_parsed_outline_manager_config_at(
    path: &Path,
) -> Result<ParsedOutlineManagerConfig, &'static str> {
    match open_and_read_regular_config(path) {
        Ok(raw) => parse_outline_manager_config(&raw),
        Err(error) if is_missing_config_candidate(&error) => Err(OUTLINE_MANAGER_CONFIG_MISSING),
        Err(_) => Err(OUTLINE_MANAGER_CONFIG_INVALID),
    }
}

/// Validates an Outline Manager config and returns its canonical one-line JSON.
pub fn normalize_outline_manager_config(raw: &str) -> Result<String, &'static str> {
    if raw.len() > MAX_OUTLINE_MANAGER_CONFIG_BYTES {
        return Err(OUTLINE_MANAGER_CONFIG_INVALID);
    }
    let value: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|_| OUTLINE_MANAGER_CONFIG_INVALID)?;
    let object = value.as_object().ok_or(OUTLINE_MANAGER_CONFIG_INVALID)?;
    let field = |name: &str| object.get(name).and_then(serde_json::Value::as_str);
    let (Some(api_url), Some(cert)) = (field("apiUrl"), field("certSha256")) else {
        return Err(OUTLINE_MANAGER_CONFIG_INVALID);
    };
    let port_ok = OUTLINE_API_URL
        .captures(api_url)
        .and_then(|captures| captures.get(2)?.as_str().parse::<u16>().ok())
        .is_some_and(|port| port > 0);
    if !port_ok || !OUTLINE_CERT_SHA256.is_match(cert) {
        return Err(OUTLINE_MANAGER_CONFIG_INVALID);
    }
    Ok(serde_json::json!({ "apiUrl": api_url, "certSha256": cert }).to_string())
}

pub(crate) fn read_outline_manager_config_at(path: &Path) -> Result<String, &'static str> {
    match open_and_read_regular_config(path) {
        Ok(raw) => normalize_outline_manager_config(&raw),
        Err(error) if is_missing_config_candidate(&error) => Err(OUTLINE_MANAGER_CONFIG_MISSING),
        Err(_) => Err(OUTLINE_MANAGER_CONFIG_INVALID),
    }
}

pub(crate) async fn handle_outline_manager_config() -> (StatusCode, Json<RunnerResponse>) {
    let path = Path::new(OUTLINE_MANAGER_CONFIG_PATH);
    match tokio::task::spawn_blocking(move || read_outline_manager_config_at(path)).await {
        Ok(Ok(config)) => (
            StatusCode::OK,
            Json(RunnerResponse {
                success: true,
                output: config,
                error: String::new(),
            }),
        ),
        Ok(Err(code)) => (
            if code == OUTLINE_MANAGER_CONFIG_MISSING {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            },
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: code.to_string(),
            }),
        ),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: OUTLINE_MANAGER_CONFIG_INVALID.to_string(),
            }),
        ),
    }
}

/// Fetches the validated Outline Manager config from the privileged runner.
/// `Ok(None)` means Outline VPN has not written one (not installed).
pub async fn dispatch_outline_manager_config() -> anyhow::Result<Option<String>> {
    let result =
        post_runner_json("/v1/outline/manager-config", &(), Duration::from_secs(5)).await?;
    if !result.success {
        if result.error == OUTLINE_MANAGER_CONFIG_MISSING {
            return Ok(None);
        }
        anyhow::bail!("runner outline manager-config error: {}", result.error);
    }
    normalize_outline_manager_config(&result.output)
        .map(Some)
        .map_err(|code| anyhow::anyhow!("runner outline manager-config error: {code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERT: &str = "0123456789ABCDEF0123456789abcdef0123456789ABCDEF0123456789ABCDEF";

    #[test]
    fn accepts_installer_output_for_ipv4_hostname_and_ipv6() {
        for host in ["203.0.113.7", "vpn.example.com", "[2001:db8::1]"] {
            let url = format!("https://{host}:28441/AbCdEf0123456789_-xy");
            let raw = format!("{{\"apiUrl\":\"{url}\",\"certSha256\":\"{CERT}\"}}\n");
            let normalized = normalize_outline_manager_config(&raw).expect(host);
            let value: serde_json::Value = serde_json::from_str(&normalized).unwrap();
            assert_eq!(value["apiUrl"], url);
            assert_eq!(value["certSha256"], CERT);
            assert_eq!(
                value.as_object().unwrap().len(),
                2,
                "extra keys are dropped"
            );
            assert!(!normalized.contains('\n'));
        }
    }

    #[test]
    fn rejects_untrusted_shapes() {
        let ok_url = "https://203.0.113.7:28441/AbCdEf0123456789";
        for raw in [
            String::new(),
            "[]".into(),
            format!("{{\"apiUrl\":\"{ok_url}\"}}"),
            format!("{{\"apiUrl\":\"http://203.0.113.7:28441/AbCdEf0123456789\",\"certSha256\":\"{CERT}\"}}"),
            format!("{{\"apiUrl\":\"https://203.0.113.7:0/AbCdEf0123456789\",\"certSha256\":\"{CERT}\"}}"),
            format!("{{\"apiUrl\":\"https://203.0.113.7:70000/AbCdEf0123456789\",\"certSha256\":\"{CERT}\"}}"),
            format!("{{\"apiUrl\":\"https://203.0.113.7:28441/short\",\"certSha256\":\"{CERT}\"}}"),
            format!("{{\"apiUrl\":\"https://user@203.0.113.7:28441/AbCdEf0123456789\",\"certSha256\":\"{CERT}\"}}"),
            format!("{{\"apiUrl\":\"{ok_url}?x=1\",\"certSha256\":\"{CERT}\"}}"),
            format!("{{\"apiUrl\":\"{ok_url}\",\"certSha256\":\"XYZ\"}}"),
            format!("{{\"apiUrl\":\"{ok_url}\",\"certSha256\":12}}"),
            format!("{{\"apiUrl\":\"{ok_url}\",\"certSha256\":\"{CERT}\",\"pad\":\"{}\"}}", "a".repeat(5000)),
        ] {
            assert_eq!(
                normalize_outline_manager_config(&raw),
                Err(OUTLINE_MANAGER_CONFIG_INVALID),
                "{raw}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn reads_regular_files_reports_missing_and_refuses_symlinks() {
        let dir = std::env::temp_dir().join(format!("af-outline-manager-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("manager-config.json");
        assert_eq!(
            read_outline_manager_config_at(&path),
            Err(OUTLINE_MANAGER_CONFIG_MISSING)
        );
        let raw = format!(
            "{{\"apiUrl\":\"https://203.0.113.7:28441/AbCdEf0123456789\",\"certSha256\":\"{CERT}\"}}\n"
        );
        std::fs::write(&path, &raw).unwrap();
        assert!(read_outline_manager_config_at(&path)
            .unwrap()
            .contains("203.0.113.7:28441"));
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(
            read_outline_manager_config_at(&link),
            Err(OUTLINE_MANAGER_CONFIG_INVALID)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
