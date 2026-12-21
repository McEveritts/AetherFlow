use crate::cli::{resolve_package_lock_name, GlobalOptions};
use crate::error::{CliError, CliResult};
use af_runner::get_runner_package_definition_in_root;
use std::path::{Path, PathBuf};

pub(crate) fn resolve_cli_package_definition(
    global: &GlobalOptions,
    pkg_id: &str,
) -> Option<af_models::Package> {
    let lock_name = resolve_package_lock_name(pkg_id);
    get_runner_package_definition_in_root(lock_name, global.root.as_deref())
        .or_else(|| get_runner_package_definition_in_root(pkg_id.trim(), global.root.as_deref()))
}

pub(crate) fn resolve_install_lock_dir(global: &GlobalOptions) -> PathBuf {
    let fs_root = af_models::resolve_package_fs_root(global.root.as_deref());
    af_models::resolve_path_for_fs_root("/install", fs_root.as_deref())
}

pub(crate) fn resolve_swizzin_lock_dir(global: &GlobalOptions) -> PathBuf {
    let fs_root = af_models::resolve_package_fs_root(global.root.as_deref());
    af_models::resolve_path_for_fs_root("/etc/Swizzin", fs_root.as_deref())
}

pub(crate) fn inspect_cli_package_receipts_for_def(
    global: &GlobalOptions,
    pkg_id: &str,
    def: Option<&af_models::Package>,
) -> CliResult<af_models::PackageReceiptStatus> {
    let explicit_lock = def
        .map(|d| d.lock_file.as_str())
        .filter(|s| !s.trim().is_empty());
    af_models::inspect_package_receipts(pkg_id, explicit_lock, global.root.as_deref())
        .map_err(CliError::PreflightOrIntegrity)
}

pub(crate) fn inspect_cli_package_receipts(
    global: &GlobalOptions,
    pkg_id: &str,
) -> CliResult<af_models::PackageReceiptStatus> {
    let def = resolve_cli_package_definition(global, pkg_id);
    inspect_cli_package_receipts_for_def(global, pkg_id, def.as_ref())
}

pub(crate) fn query_persisted_ingress_port_from_sqlite(
    db_path: &Path,
    app_name: &str,
) -> Option<i32> {
    if !db_path.is_file() {
        return None;
    }
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    if let Ok(port) = conn.query_row(
        "SELECT listen_port FROM app_ingress_configs WHERE LOWER(app_name) = LOWER(?1) LIMIT 1",
        [app_name],
        |r| r.get::<_, i32>(0),
    ) {
        if (1024..=65535).contains(&port) {
            return Some(port);
        }
    }
    if let Ok(json_raw) = conn.query_row(
        "SELECT config_json FROM retained_app_ingress_configs WHERE LOWER(app_name) = LOWER(?1) LIMIT 1",
        [app_name],
        |r| r.get::<_, String>(0),
    ) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_raw) {
            if let Some(port) = val
                .get("listen_port")
                .or_else(|| val.get("listenPort"))
                .and_then(|v| v.as_i64())
                .and_then(|p| i32::try_from(p).ok())
            {
                if (1..=65535).contains(&port) {
                    return Some(port);
                }
            }
        }
    }
    None
}

pub(crate) fn candidate_cli_sqlite_dbs(global: &GlobalOptions) -> Vec<PathBuf> {
    af_runner::candidate_package_sqlite_dbs(global.root.as_deref())
}

fn query_selected_channel_from_sqlite(db_path: &Path, pkg_id: &str) -> Option<String> {
    if !db_path.is_file() {
        return None;
    }
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    let raw = conn
        .query_row(
            "SELECT COALESCE(selected_channel, '') FROM package_update_channels WHERE LOWER(package_name) = LOWER(?1) LIMIT 1",
            [pkg_id],
            |r| r.get::<_, String>(0),
        )
        .ok()?;
    af_models::normalize_selected_channel(&raw)
        .ok()
        .map(str::to_string)
}

pub(crate) fn source_key_matches_channel(source_key: &str, expected_channel: &str) -> bool {
    let expected = expected_channel.trim().to_ascii_lowercase();
    let trimmed = source_key.trim();
    if trimmed.is_empty() {
        return expected.is_empty() || expected == af_models::UPDATE_CHANNEL_STABLE;
    }
    let trailing = trimmed
        .rsplit('|')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if expected.is_empty() || expected == af_models::UPDATE_CHANNEL_STABLE {
        trailing != af_models::UPDATE_CHANNEL_NIGHTLY
    } else {
        trailing == expected || trailing == "prerelease"
    }
}

fn query_app_update_target_version_from_sqlite(
    db_path: &Path,
    pkg_id: &str,
    expected_channel: &str,
) -> Option<String> {
    if !db_path.is_file() {
        return None;
    }
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    let with_source_sql = "SELECT COALESCE(latest_version, ''), COALESCE(last_error, ''), COALESCE(source_key, '') FROM app_updates WHERE LOWER(package_name) = LOWER(?1) LIMIT 1";
    let with_err_sql = "SELECT COALESCE(latest_version, ''), COALESCE(last_error, ''), '' FROM app_updates WHERE LOWER(package_name) = LOWER(?1) LIMIT 1";
    let fallback_sql = "SELECT COALESCE(latest_version, ''), '', '' FROM app_updates WHERE LOWER(package_name) = LOWER(?1) LIMIT 1";
    let (latest, last_error, source_key) = match conn.query_row(with_source_sql, [pkg_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    }) {
        Ok(triple) => triple,
        Err(err) if err.to_string().contains("no such column") => {
            match conn.query_row(with_err_sql, [pkg_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            }) {
                Ok(triple) => triple,
                Err(err2) if err2.to_string().contains("no such column") => conn
                    .query_row(fallback_sql, [pkg_id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                    .ok()?,
                Err(_) => return None,
            }
        }
        Err(_) => return None,
    };
    if !last_error.trim().is_empty() {
        return None;
    }
    if !source_key_matches_channel(&source_key, expected_channel) {
        return None;
    }
    normalize_discovered_target_version(&latest)
}

fn normalize_discovered_target_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    let stripped = if (trimmed.starts_with('v') || trimmed.starts_with('V'))
        && trimmed[1..].starts_with(|c: char| c.is_ascii_digit())
    {
        &trimmed[1..]
    } else {
        trimmed
    };
    if stripped.len() <= 128 && af_release::lifecycle::validate_target_version(stripped) {
        Some(stripped.to_string())
    } else if af_release::lifecycle::validate_target_version(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn validate_cli_discovered_version(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(format!(
            "discovered version {:?} is empty or exceeds 128 characters",
            trimmed
        ));
    }
    if !af_release::lifecycle::validate_single_version_token(trimmed) {
        return Err(format!(
            "discovered version {:?} contains disallowed characters",
            trimmed
        ));
    }
    Ok(trimmed.to_string())
}

fn is_loopback_http_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn ensure_safe_cli_upstream_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.starts_with("https://") {
        return Ok(());
    }
    if is_loopback_http_url(trimmed) {
        return Ok(());
    }
    Err(format!(
        "refused non-HTTPS upstream discovery URL '{}'",
        trimmed
    ))
}

fn decode_chunked_http_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < raw.len() {
        let Some(rel_end) = raw[idx..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let line = String::from_utf8_lossy(&raw[idx..idx + rel_end]);
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        idx += rel_end + 2;
        if chunk_len == 0 || idx + chunk_len > raw.len() {
            break;
        }
        out.extend_from_slice(&raw[idx..idx + chunk_len]);
        idx += chunk_len;
        if raw[idx..].starts_with(b"\r\n") {
            idx += 2;
        }
    }
    out
}

const CLI_DEFAULT_MAX_HTTP_BYTES: usize = 4 * 1024 * 1024;
const CLI_APT_INDEX_MAX_HTTP_BYTES: usize = 16 * 1024 * 1024;

fn http_get_bytes_with_headers(
    url: &str,
    extra_headers: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    http_get_bytes_with_headers_bounded(url, extra_headers, CLI_DEFAULT_MAX_HTTP_BYTES)
}

fn http_get_bytes_with_headers_bounded(
    url: &str,
    extra_headers: &[(&str, &str)],
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    ensure_safe_cli_upstream_url(url)?;
    if let Some(rest) = url.strip_prefix("http://") {
        use std::io::{Read, Write};
        use std::net::{TcpStream, ToSocketAddrs};
        use std::time::Duration;

        let (authority, path_part) = match rest.find('/') {
            Some(pos) => (&rest[..pos], &rest[pos..]),
            None => (rest, "/"),
        };
        let host_port = if authority.contains(':') {
            authority.to_string()
        } else {
            format!("{authority}:80")
        };
        let addr = host_port
            .to_socket_addrs()
            .map_err(|e| format!("failed to resolve {host_port}: {e}"))?
            .next()
            .ok_or_else(|| format!("no socket address resolved for {host_port}"))?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| format!("failed to connect to {host_port}: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut req = format!(
            "GET {path_part} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: AetherFlow-CLI\r\nConnection: close\r\n"
        );
        let mut has_accept = false;
        for (k, v) in extra_headers {
            if k.eq_ignore_ascii_case("accept") {
                has_accept = true;
            }
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        if !has_accept {
            req.push_str("Accept: application/json\r\n");
        }
        req.push_str("\r\n");
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("failed writing HTTP request to {host_port}: {e}"))?;
        let mut buf = Vec::new();
        let read_limit = max_bytes.saturating_add(64 * 1024);
        stream
            .take(read_limit as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed reading HTTP response from {host_port}: {e}"))?;
        let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Err(format!("malformed HTTP response from {host_port}"));
        };
        let headers = String::from_utf8_lossy(&buf[..hdr_end]);
        let status_line = headers.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        if !(200..300).contains(&status_code) {
            return Err(format!("upstream HTTP {status_code} from {url}"));
        }
        let body_bytes = &buf[hdr_end + 4..];
        let decoded = if headers.lines().any(|l| {
            l.to_ascii_lowercase()
                .contains("transfer-encoding: chunked")
        }) {
            decode_chunked_http_body(body_bytes)
        } else {
            body_bytes.to_vec()
        };
        if decoded.len() > max_bytes {
            return Err(format!(
                "upstream response from {url} exceeded {max_bytes} byte limit"
            ));
        }
        return Ok(decoded);
    }

    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "10",
        "--max-time",
        "20",
        "-A",
        "AetherFlow-CLI",
    ]);
    let mut has_accept = false;
    let mut has_auth = false;
    for (k, v) in extra_headers {
        if k.eq_ignore_ascii_case("accept") {
            has_accept = true;
        }
        if k.eq_ignore_ascii_case("authorization") {
            has_auth = true;
        }
        cmd.arg("-H").arg(format!("{k}: {v}"));
    }
    if !has_accept {
        cmd.args(["-H", "Accept: application/json"]);
    }
    if !has_auth {
        if let Ok(token) =
            std::env::var("AF_GITHUB_TOKEN").or_else(|_| std::env::var("GITHUB_TOKEN"))
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() && url.contains("github.com") {
                cmd.arg("-H")
                    .arg(format!("Authorization: Bearer {trimmed}"));
            }
        }
    }
    let output = cmd
        .arg(url)
        .output()
        .map_err(|e| format!("failed to execute curl for upstream discovery: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "upstream request to {url} failed ({})",
            stderr.trim()
        ));
    }
    if output.stdout.len() > max_bytes {
        return Err(format!(
            "upstream response from {url} exceeded {max_bytes} byte limit"
        ));
    }
    Ok(output.stdout)
}

fn http_get_text(url: &str) -> Result<String, String> {
    let bytes = http_get_bytes_with_headers(url, &[])?;
    String::from_utf8(bytes).map_err(|e| format!("invalid UTF-8 from upstream {url}: {e}"))
}

fn map_cli_oci_arch(
    host_arch: &str,
    allow_armv7: bool,
    label: &str,
) -> Result<(&'static str, Option<&'static str>), String> {
    match host_arch {
        "x86_64" | "amd64" => Ok(("amd64", None)),
        "aarch64" | "arm64" => Ok(("arm64", None)),
        "arm" | "armv7" | "armv7l" | "armhf" if allow_armv7 => Ok(("arm", Some("v7"))),
        other => Err(format!(
            "{label} official OCI images support linux/amd64 and linux/arm64 (host arch: {other})"
        )),
    }
}

fn resolve_cli_oci_image_config(
    registry_base: &str,
    repo_path: &str,
    tag: &str,
    host_arch: &str,
    allow_armv7: bool,
    label: &str,
) -> Result<serde_json::Value, String> {
    use sha2::{Digest, Sha256};

    let (oci_arch, oci_variant) = map_cli_oci_arch(host_arch, allow_armv7, label)?;
    let base = registry_base.trim().trim_end_matches('/');
    let clean_repo = repo_path.trim().trim_matches('/');
    let clean_tag = tag.trim();
    if base.is_empty() || clean_repo.is_empty() || clean_tag.is_empty() {
        return Err(format!("invalid OCI image reference for {label}"));
    }

    let token_url = format!("{base}/token?scope=repository:{clean_repo}:pull");
    let token_bytes = http_get_bytes_with_headers(&token_url, &[])?;
    let token_resp: serde_json::Value = serde_json::from_slice(&token_bytes)
        .map_err(|e| format!("invalid GHCR token JSON: {e}"))?;
    let token = token_resp
        .get("token")
        .or_else(|| token_resp.get("access_token"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing GHCR pull token for {clean_repo}"))?;
    let auth_header = format!("Bearer {token}");

    let accept = "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";
    let reg_base = format!("{base}/v2/{clean_repo}");
    let manifest_headers = [("Authorization", auth_header.as_str()), ("Accept", accept)];

    let index_bytes = http_get_bytes_with_headers(
        &format!("{reg_base}/manifests/{clean_tag}"),
        &manifest_headers,
    )?;
    let index: serde_json::Value = serde_json::from_slice(&index_bytes)
        .map_err(|e| format!("invalid {label} GHCR manifest JSON: {e}"))?;

    let is_sha256_digest = |d: &str| {
        d.strip_prefix("sha256:")
            .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let verify_sha256_bytes = |bytes: &[u8], expected: &str, kind: &str| -> Result<(), String> {
        let expected_hex = expected
            .strip_prefix("sha256:")
            .ok_or_else(|| format!("invalid sha256 digest for {kind}: {expected}"))?
            .to_ascii_lowercase();
        let actual_hex = hex::encode(Sha256::digest(bytes));
        if actual_hex != expected_hex {
            return Err(format!(
                "{kind} SHA-256 digest mismatch: expected {expected_hex}, got {actual_hex}"
            ));
        }
        Ok(())
    };

    let manifest: serde_json::Value =
        if let Some(manifests) = index.get("manifests").and_then(|v| v.as_array()) {
            let plat_digest = manifests
                .iter()
                .find(|m| {
                    let is_attestation = m
                        .get("annotations")
                        .and_then(|a| a.get("vnd.docker.reference.type"))
                        .and_then(|v| v.as_str())
                        == Some("attestation-manifest");
                    if is_attestation {
                        return false;
                    }
                    let os_ok = m
                        .get("platform")
                        .and_then(|p| p.get("os"))
                        .and_then(|v| v.as_str())
                        == Some("linux");
                    let arch_ok = m
                        .get("platform")
                        .and_then(|p| p.get("architecture"))
                        .and_then(|v| v.as_str())
                        == Some(oci_arch);
                    let variant_ok = match oci_variant {
                        Some(expected_var) => {
                            let v = m
                                .get("platform")
                                .and_then(|p| p.get("variant"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            v.is_empty() || v.eq_ignore_ascii_case(expected_var)
                        }
                        None => true,
                    };
                    os_ok && arch_ok && variant_ok
                })
                .and_then(|m| m.get("digest"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    format!("{label} GHCR {clean_tag} image has no linux/{oci_arch} manifest")
                })?;
            if !is_sha256_digest(plat_digest) {
                return Err(format!(
                    "invalid {label} GHCR manifest digest: {plat_digest}"
                ));
            }
            let plat_bytes = http_get_bytes_with_headers(
                &format!("{reg_base}/manifests/{plat_digest}"),
                &manifest_headers,
            )?;
            verify_sha256_bytes(&plat_bytes, plat_digest, &format!("{label} GHCR manifest"))?;
            serde_json::from_slice(&plat_bytes)
                .map_err(|e| format!("invalid {label} platform manifest JSON: {e}"))?
        } else {
            index
        };

    let config_digest = manifest
        .get("config")
        .and_then(|c| c.get("digest"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing config digest in {label} GHCR manifest"))?;
    if !is_sha256_digest(config_digest) {
        return Err(format!(
            "invalid {label} GHCR config digest: {config_digest}"
        ));
    }

    let config_bytes = http_get_bytes_with_headers(
        &format!("{reg_base}/blobs/{config_digest}"),
        &[("Authorization", auth_header.as_str())],
    )?;
    verify_sha256_bytes(
        &config_bytes,
        config_digest,
        &format!("{label} GHCR config blob"),
    )?;
    let config: serde_json::Value = serde_json::from_slice(&config_bytes)
        .map_err(|e| format!("invalid {label} OCI config JSON: {e}"))?;

    let img_os = config
        .get("os")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !img_os.eq_ignore_ascii_case("linux") {
        return Err(format!(
            "unexpected {label} GHCR image OS: {}",
            if img_os.is_empty() {
                "<missing>"
            } else {
                img_os
            }
        ));
    }
    let img_arch = config
        .get("architecture")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !img_arch.eq_ignore_ascii_case(oci_arch) {
        return Err(format!(
            "unexpected {label} GHCR image arch: {} (expected {oci_arch})",
            if img_arch.is_empty() {
                "<missing>"
            } else {
                img_arch
            }
        ));
    }

    Ok(config)
}

pub(crate) fn discover_latest_silo_oci_revision(host_arch: &str) -> Result<String, String> {
    let ghcr_base = std::env::var("AETHERFLOW_SILO_GHCR_BASE")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "https://ghcr.io".to_string());

    let config = resolve_cli_oci_image_config(
        &ghcr_base,
        "silo-server/silo-server",
        "latest",
        host_arch,
        false,
        "Silo Server",
    )?;

    config
        .get("config")
        .and_then(|c| c.get("Labels"))
        .and_then(|l| l.get("org.opencontainers.image.revision"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "Silo Server GHCR image missing valid 40-char revision label".to_string())
}

fn parse_cli_oci_image_reference(image_ref: &str) -> Result<(String, String), String> {
    let trimmed = image_ref.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("empty OCI image reference".to_string());
    }
    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        let scheme = if trimmed.starts_with("https://") {
            "https"
        } else {
            "http"
        };
        let (host, path) = rest
            .split_once('/')
            .ok_or_else(|| format!("OCI image reference '{trimmed}' missing repository path"))?;
        let repo = path.trim_matches('/');
        if host.is_empty() || repo.is_empty() {
            return Err(format!("invalid OCI image reference '{trimmed}'"));
        }
        return Ok((format!("{scheme}://{host}"), repo.to_string()));
    }
    let (host, path) = trimmed
        .split_once('/')
        .ok_or_else(|| format!("OCI image reference '{trimmed}' missing registry host"))?;
    let repo = path.trim_matches('/');
    if host.is_empty() || repo.is_empty() {
        return Err(format!("invalid OCI image reference '{trimmed}'"));
    }
    Ok((format!("https://{host}"), repo.to_string()))
}

fn discover_cli_oci_image_version(
    image_ref: &str,
    tag: &str,
    host_arch: &str,
) -> Result<String, String> {
    let (registry_base, repo_path) = parse_cli_oci_image_reference(image_ref)?;
    let config =
        resolve_cli_oci_image_config(&registry_base, &repo_path, tag, host_arch, true, &repo_path)?;
    let raw_ver = config
        .get("config")
        .and_then(|c| c.get("Labels"))
        .and_then(|l| l.get("org.opencontainers.image.version"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!("OCI image '{repo_path}:{tag}' missing org.opencontainers.image.version label")
        })?;
    let stripped = raw_ver
        .strip_prefix('v')
        .or_else(|| raw_ver.strip_prefix('V'))
        .filter(|s| s.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or(raw_ver);
    validate_cli_discovered_version(stripped)
}

fn load_package_automation_spec(
    global: &GlobalOptions,
    pkg_id: &str,
) -> Result<serde_json::Value, String> {
    let mut candidate_paths = Vec::new();
    if let Some(ref root) = global.root {
        candidate_paths.push(root.join("opt/AetherFlow/config/package_automation.json"));
        candidate_paths.push(root.join("etc/aetherflow/package_automation.json"));
        candidate_paths.push(root.join("config/package_automation.json"));
    } else {
        if let Ok(custom) = std::env::var("AETHERFLOW_PACKAGE_AUTOMATION_PATH") {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                candidate_paths.push(PathBuf::from(trimmed));
            }
        }
        candidate_paths.push(PathBuf::from(
            "/opt/AetherFlow/config/package_automation.json",
        ));
        candidate_paths.push(PathBuf::from("/etc/aetherflow/package_automation.json"));
        candidate_paths.push(PathBuf::from("config/package_automation.json"));
    }

    let raw_catalog = candidate_paths
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .or_else(|| {
            if global.root.is_none() {
                Some(crate::EMBEDDED_PACKAGE_AUTOMATION_JSON.to_string())
            } else {
                None
            }
        })
        .ok_or_else(|| "no package_automation.json catalog available".to_string())?;

    let parsed: serde_json::Value = serde_json::from_str(&raw_catalog)
        .map_err(|e| format!("invalid package_automation.json: {e}"))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| "package_automation.json root must be an object".to_string())?;

    let lock_name = resolve_package_lock_name(pkg_id);
    for candidate_key in [pkg_id, lock_name] {
        if let Some((_, v)) = obj
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(candidate_key))
        {
            return Ok(v.clone());
        }
    }
    Err(format!(
        "package '{}' has no upstream automation entry",
        pkg_id
    ))
}

fn spec_non_empty_str<'a>(spec: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    spec.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn resolve_cli_upstream_api_base(spec: &serde_json::Value, env_var: &str, default: &str) -> String {
    spec_non_empty_str(spec, "api_base_url")
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var(env_var)
                .ok()
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| default.to_string())
}

fn discover_latest_github_tag(
    api_base: &str,
    repo: &str,
    missing_label: &str,
    invalid_label: &str,
) -> Result<String, String> {
    let tags_url = format!("{api_base}/repos/{repo}/tags?per_page=1");
    let body = http_get_text(&tags_url)?;
    let val: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("invalid JSON from {tags_url}: {e}"))?;
    let tag = val
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("name"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("no {missing_label} found for {repo}"))?;
    af_release::lifecycle::github_package_release_tag(repo, tag)
        .and_then(normalize_discovered_target_version)
        .ok_or_else(|| format!("invalid {invalid_label} {:?} for {repo}", tag))
}

fn cli_github_release_timestamp(rel: &serde_json::Value) -> Option<chrono::DateTime<chrono::Utc>> {
    for key in ["created_at", "published_at"] {
        if let Some(raw) = rel
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
                return Some(dt.with_timezone(&chrono::Utc));
            }
        }
    }
    None
}

fn cli_page_chronological_bounds(
    page: &[serde_json::Value],
) -> Option<(chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)> {
    let mut first_ts: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut last_ts: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut running_min: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut count = 0usize;
    let max_jitter = chrono::Duration::hours(48);

    for rel in page {
        if rel.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let ts = cli_github_release_timestamp(rel)?;
        if first_ts.is_none() {
            first_ts = Some(ts);
            running_min = Some(ts);
        } else if let Some(min_seen) = running_min {
            if ts > min_seen + max_jitter {
                return None;
            }
            if ts < min_seen {
                running_min = Some(ts);
            }
        }
        last_ts = Some(ts);
        count += 1;
    }

    let (first, last) = (first_ts?, last_ts?);
    if count < 2 || first <= last {
        return None;
    }
    Some((first, last))
}

fn cli_can_stop_release_pagination_early(
    page: &[serde_json::Value],
    best_version: Option<&str>,
    best_ts: Option<chrono::DateTime<chrono::Utc>>,
    page_last_eligible_version: Option<&str>,
    version_scheme: &str,
) -> bool {
    let (Some(best_ver), Some(best_ts)) = (best_version, best_ts) else {
        return false;
    };
    let Some((_, last_ts)) = cli_page_chronological_bounds(page) else {
        return false;
    };
    let age_span = best_ts.signed_duration_since(last_ts);
    if age_span >= chrono::Duration::hours(24)
        && page_last_eligible_version.is_some_and(|v| {
            compare_cli_versions_for_scheme(v, best_ver, version_scheme) == std::cmp::Ordering::Less
        })
    {
        return true;
    }
    age_span >= chrono::Duration::days(7)
}

pub(crate) fn discover_listenarr_github_target_for_arch(
    api_base: &str,
    repo: &str,
    channel: &str,
    host_arch: &str,
) -> Result<String, String> {
    let asset_suffix = af_runner::listenarr_release_asset_suffix_for_arch(host_arch)?;
    let effective_channel = if channel.trim().eq_ignore_ascii_case("prerelease") {
        "prerelease"
    } else {
        "stable"
    };
    let is_stable = effective_channel == "stable";

    const PAGE_SIZE: usize = 100;
    const MAX_PAGES: usize = 10;
    let mut best_candidate: Option<(String, bool, Option<chrono::DateTime<chrono::Utc>>)> = None;
    for page in 1..=MAX_PAGES {
        let releases_url =
            format!("{api_base}/repos/{repo}/releases?per_page={PAGE_SIZE}&page={page}");
        let body = http_get_text(&releases_url)?;
        let val: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| format!("invalid JSON from {releases_url}: {e}"))?;
        let page_items: Vec<serde_json::Value> = match val {
            serde_json::Value::Array(arr) => arr,
            obj @ serde_json::Value::Object(_) => vec![obj],
            _ => {
                return Err(format!(
                    "unexpected GitHub releases JSON shape from {releases_url}"
                ));
            }
        };
        let page_len = page_items.len();
        let mut page_last_eligible_version: Option<String> = None;
        for rel in &page_items {
            if rel.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let rel_prerelease = rel
                .get("prerelease")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_stable && rel_prerelease {
                continue;
            }
            let Some(tag_name) = rel
                .get("tag_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(version) = normalize_discovered_target_version(tag_name) else {
                continue;
            };
            let is_pre = rel_prerelease || version.contains('-');
            if is_stable && is_pre {
                continue;
            }

            let Some(assets) = rel.get("assets").and_then(|v| v.as_array()) else {
                continue;
            };
            let has_checksum_companion = assets.iter().any(|asset| {
                let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let url = asset
                    .get("browser_download_url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                af_runner::listenarr_is_official_checksum_companion(tag_name, name, url)
            });
            let matching_assets: Vec<&serde_json::Value> = assets
                .iter()
                .filter(|asset| {
                    asset
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .is_some_and(|name| name.ends_with(asset_suffix))
                })
                .collect();
            if matching_assets.len() != 1 {
                continue;
            }
            let asset = matching_assets[0];
            let asset_name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let asset_url = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let asset_digest = asset.get("digest").and_then(|v| v.as_str());
            if !af_runner::listenarr_release_asset_is_eligible(
                tag_name,
                asset_name,
                asset_url,
                asset_digest,
                has_checksum_companion,
                asset_suffix,
            ) {
                continue;
            }

            page_last_eligible_version = Some(version.clone());
            let ts = cli_github_release_timestamp(rel);
            match &best_candidate {
                None => {
                    best_candidate = Some((version, is_pre, ts));
                }
                Some((current_ver, current_is_pre, _)) => {
                    let ord = af_release::lifecycle::compare_versions(&version, current_ver);
                    let should_replace = match ord {
                        std::cmp::Ordering::Greater => true,
                        std::cmp::Ordering::Equal => !is_pre && *current_is_pre,
                        std::cmp::Ordering::Less => false,
                    };
                    if should_replace {
                        best_candidate = Some((version, is_pre, ts));
                    }
                }
            }
        }

        if cli_can_stop_release_pagination_early(
            &page_items,
            best_candidate.as_ref().map(|(v, _, _)| v.as_str()),
            best_candidate.as_ref().and_then(|(_, _, ts)| *ts),
            page_last_eligible_version.as_deref(),
            "",
        ) {
            break;
        }
        if page == MAX_PAGES && page_len >= PAGE_SIZE {
            return Err(format!(
                "GitHub release pagination exceeded maximum page limit ({MAX_PAGES}) for '{repo}'"
            ));
        }
        if page_len < PAGE_SIZE {
            break;
        }
    }

    best_candidate.map(|(ver, _, _)| ver).ok_or_else(|| {
        format!(
            "no eligible official Listenarr release found in '{}' on channel '{}' with a verified {} asset for host architecture '{}'",
            repo,
            effective_channel,
            asset_suffix,
            host_arch.trim()
        )
    })
}

fn compare_cli_versions_for_scheme(a: &str, b: &str, version_scheme: &str) -> std::cmp::Ordering {
    match version_scheme.trim().to_ascii_lowercase().as_str() {
        "debian" | "date" => af_release::lifecycle::compare_debian_versions_str(a, b),
        _ => af_release::lifecycle::compare_versions(a, b),
    }
}

fn cli_is_sha256_digest(value: &str) -> bool {
    value
        .trim()
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn cli_github_nightly_release_has_verified_host_arch_asset(
    repo: &str,
    rel: &serde_json::Value,
    tag_name: &str,
    version: &str,
    asset_re: Option<&regex::Regex>,
    host_arch: &str,
) -> bool {
    let assets = rel
        .get("assets")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let has_sha = |asset: &serde_json::Value| {
        asset
            .get("digest")
            .and_then(|v| v.as_str())
            .is_some_and(cli_is_sha256_digest)
    };
    fn asset_name(asset: &serde_json::Value) -> &str {
        asset
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
    }
    let repo_lower = repo.trim().to_ascii_lowercase();
    match repo_lower.as_str() {
        "home-assistant/core" | "thelounge/thelounge" => true,
        "sonarr/sonarr" | "radarr/radarr" | "lidarr/lidarr" | "prowlarr/prowlarr" => {
            let (title, stable_branch) = match repo_lower.as_str() {
                "sonarr/sonarr" => ("Sonarr", "main"),
                "radarr/radarr" => ("Radarr", "master"),
                "lidarr/lidarr" => ("Lidarr", "master"),
                _ => ("Prowlarr", "master"),
            };
            let servarr_arch = match host_arch {
                "x86_64" | "amd64" => "x64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "arm",
                _ => return false,
            };
            let is_prerelease = rel
                .get("prerelease")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let prefix = format!("{title}.");
            let suffixes = [
                format!(".{version}.linux-core-{servarr_arch}.tar.gz"),
                format!(".{version}.linux-{servarr_arch}.tar.gz"),
            ];
            let branch_allowed =
                |branch: &str| branch == "develop" || (branch == stable_branch && !is_prerelease);
            assets.iter().any(|asset| {
                has_sha(asset)
                    && asset_name(asset).strip_prefix(&prefix).is_some_and(|rest| {
                        suffixes
                            .iter()
                            .any(|suf| rest.strip_suffix(suf).is_some_and(branch_allowed))
                    })
            })
        }
        "morpheus65535/bazarr" => assets
            .iter()
            .any(|asset| has_sha(asset) && asset_name(asset) == "bazarr.zip"),
        "adguardteam/adguardhome" => {
            let agh_arch = match host_arch {
                "x86_64" | "amd64" => "amd64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "armv7",
                _ => return false,
            };
            let expected = format!("AdGuardHome_linux_{agh_arch}.tar.gz");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "duplicati/duplicati" => {
            let dup_arch = match host_arch {
                "x86_64" | "amd64" => "linux-x64",
                "aarch64" | "arm64" => "linux-arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "linux-arm7",
                _ => return false,
            };
            let gui = format!("-{dup_arch}-gui.deb");
            let cli = format!("-{dup_arch}-cli.deb");
            assets.iter().any(|asset| {
                let name = asset_name(asset);
                has_sha(asset) && (name.ends_with(&gui) || name.ends_with(&cli))
            })
        }
        "mediabrowser/emby.releases" => {
            let deb_arch = match host_arch {
                "x86_64" | "amd64" => "amd64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "armhf",
                _ => return false,
            };
            let expected = format!("emby-server-deb_{version}_{deb_arch}.deb");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "mceveritts/mchub" => {
            let mh_arch = match host_arch {
                "x86_64" | "amd64" => "x86_64",
                "aarch64" | "arm64" => "aarch64",
                _ => return false,
            };
            let expected = format!("mchub-v{version}-linux-{mh_arch}.tar.gz");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "nextcloud-releases/server" => {
            let zip_name = format!("nextcloud-{version}.zip");
            let bz2_name = format!("nextcloud-{version}.tar.bz2");
            assets.iter().any(|asset| {
                let name = asset_name(asset);
                has_sha(asset)
                    && (name.eq_ignore_ascii_case(&zip_name)
                        || name.eq_ignore_ascii_case(&bz2_name))
            })
        }
        "nzbgetcom/nzbget" => assets.iter().any(|asset| {
            has_sha(asset) && asset_re.is_none_or(|re| re.is_match(asset_name(asset)))
        }),
        "ombi-app/ombi" => {
            let ombi_arch = match host_arch {
                "x86_64" | "amd64" => "x64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "arm",
                _ => return false,
            };
            let expected = format!("linux-{ombi_arch}.tar.gz");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "paperless-ngx/paperless-ngx" => {
            let by_tag = format!("paperless-ngx-{tag_name}.tar.xz");
            let by_ver = format!("paperless-ngx-v{version}.tar.xz");
            assets.iter().any(|asset| {
                let name = asset_name(asset);
                has_sha(asset) && (name == by_tag || name == by_ver)
            })
        }
        "prometheus/prometheus" => {
            let prom_arch = match host_arch {
                "x86_64" | "amd64" => "amd64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "armv7",
                _ => return false,
            };
            let expected = format!("prometheus-{version}.linux-{prom_arch}.tar.gz");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "autobrr/qui" => {
            let qui_arch = match host_arch {
                "x86_64" | "amd64" => "linux_x86_64",
                "aarch64" | "arm64" => "linux_arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "linux_arm",
                _ => return false,
            };
            let expected = format!("qui_{version}_{qui_arch}.tar.gz");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "usememos/memos" => {
            let memos_arch = match host_arch {
                "x86_64" | "amd64" => "linux_amd64",
                "aarch64" | "arm64" => "linux_arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "linux_armv7",
                _ => return false,
            };
            let expected = format!("memos_{version}_{memos_arch}.tar.gz");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "bitmagnet-io/bitmagnet" => {
            let bm_arch = match host_arch {
                "x86_64" | "amd64" => "x86_64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "arm",
                _ => return false,
            };
            let expected = format!("bitmagnet_{version}_linux_{bm_arch}.tar.gz");
            if assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
            {
                return true;
            }
            let is_prerelease = rel
                .get("prerelease")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || version.contains('-');
            if is_prerelease {
                return false;
            }
            let checksums = format!("bitmagnet_{version}_checksums.txt");
            assets.iter().any(|asset| asset_name(asset) == expected)
                && assets.iter().any(|asset| asset_name(asset) == checksums)
        }
        "sysadminsmedia/homebox" => {
            let hb_arch = match host_arch {
                "x86_64" | "amd64" => "x86_64",
                "aarch64" | "arm64" => "arm64",
                "riscv64" => "riscv64",
                _ => return false,
            };
            let expected = format!("homebox_Linux_{hb_arch}.tar.gz");
            assets
                .iter()
                .any(|asset| has_sha(asset) && asset_name(asset) == expected)
        }
        "sabnzbd/sabnzbd" => {
            let by_tag = format!("SABnzbd-{tag_name}-src.tar.gz");
            let by_ver = format!("SABnzbd-{version}-src.tar.gz");
            assets.iter().any(|asset| {
                let name = asset_name(asset);
                has_sha(asset) && (name == by_tag || name == by_ver)
            })
        }
        _ => {
            if let Some(re) = asset_re {
                assets
                    .iter()
                    .any(|asset| has_sha(asset) && re.is_match(asset_name(asset)))
            } else if !assets.is_empty() {
                assets.iter().any(has_sha)
            } else {
                true
            }
        }
    }
}

fn discover_cli_github_release_for_spec(
    api_base: &str,
    repo: &str,
    channel: &str,
    tag_pattern: &str,
    asset_pattern: &str,
    version_scheme: &str,
) -> Result<String, String> {
    discover_cli_github_release_for_spec_for_arch(
        api_base,
        repo,
        channel,
        tag_pattern,
        asset_pattern,
        version_scheme,
        std::env::consts::ARCH,
    )
}

fn discover_cli_github_release_for_spec_for_arch(
    api_base: &str,
    repo: &str,
    channel: &str,
    tag_pattern: &str,
    asset_pattern: &str,
    version_scheme: &str,
    host_arch: &str,
) -> Result<String, String> {
    let eff_channel = channel.trim().to_ascii_lowercase();
    let is_stable = eff_channel.is_empty() || eff_channel == "stable";
    if is_stable && tag_pattern.trim().is_empty() && asset_pattern.trim().is_empty() {
        let release_url = format!("{api_base}/repos/{repo}/releases/latest");
        if let Ok(body) = http_get_text(&release_url) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
                if let Some(tag) = val.get("tag_name").and_then(|v| v.as_str()) {
                    if let Some(ver) = af_release::lifecycle::github_package_release_tag(repo, tag)
                        .and_then(normalize_discovered_target_version)
                    {
                        return Ok(ver);
                    }
                }
            }
        }
        return discover_latest_github_tag(
            api_base,
            repo,
            "upstream release or tag",
            "upstream tag",
        );
    }

    let tag_re = if !tag_pattern.trim().is_empty() {
        Some(
            regex::Regex::new(tag_pattern.trim())
                .map_err(|e| format!("invalid tag_pattern {:?}: {e}", tag_pattern))?,
        )
    } else {
        None
    };
    let asset_re = if !asset_pattern.trim().is_empty() {
        Some(
            regex::Regex::new(asset_pattern.trim())
                .map_err(|e| format!("invalid asset_pattern {:?}: {e}", asset_pattern))?,
        )
    } else {
        None
    };
    let asset_has_version_group = asset_re
        .as_ref()
        .is_some_and(|re| re.capture_names().flatten().any(|n| n == "version"));

    const PAGE_SIZE: usize = 100;
    const MAX_PAGES: usize = 5;
    let mut best: Option<(String, bool, Option<chrono::DateTime<chrono::Utc>>)> = None;

    for page in 1..=MAX_PAGES {
        let url = format!("{api_base}/repos/{repo}/releases?per_page={PAGE_SIZE}&page={page}");
        let body = http_get_text(&url)?;
        let val: serde_json::Value =
            serde_json::from_str(&body).map_err(|e| format!("invalid JSON from {url}: {e}"))?;
        let page_items: Vec<serde_json::Value> = match val {
            serde_json::Value::Array(arr) => arr,
            obj @ serde_json::Value::Object(_) => vec![obj],
            _ => {
                return Err(format!("unexpected GitHub releases JSON shape from {url}"));
            }
        };
        let page_len = page_items.len();
        let mut page_last_ver: Option<String> = None;

        for rel in &page_items {
            if rel.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let rel_prerelease = rel
                .get("prerelease")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_stable && rel_prerelease {
                continue;
            }
            let Some(tag_name) = rel
                .get("tag_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if let Some(ref re) = tag_re {
                if !re.is_match(tag_name) {
                    continue;
                }
            }

            let mut candidate_versions: Vec<String> = Vec::new();
            if let Some(ref re) = asset_re {
                let Some(assets) = rel.get("assets").and_then(|v| v.as_array()) else {
                    continue;
                };
                if asset_has_version_group {
                    for asset in assets {
                        if !is_stable
                            && !asset
                                .get("digest")
                                .and_then(|v| v.as_str())
                                .is_some_and(cli_is_sha256_digest)
                        {
                            continue;
                        }
                        let Some(name) = asset.get("name").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        if let Some(caps) = re.captures(name) {
                            if let Some(m) = caps.name("version") {
                                if let Some(v) = normalize_discovered_target_version(m.as_str()) {
                                    candidate_versions.push(v);
                                }
                            }
                        }
                    }
                    if candidate_versions.is_empty() {
                        continue;
                    }
                } else {
                    let any_match = assets.iter().any(|asset| {
                        asset
                            .get("name")
                            .and_then(|v| v.as_str())
                            .is_some_and(|name| re.is_match(name))
                            && (is_stable
                                || asset
                                    .get("digest")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(cli_is_sha256_digest))
                    });
                    if !any_match {
                        continue;
                    }
                }
            }

            if candidate_versions.is_empty() {
                let raw_tag = af_release::lifecycle::github_package_release_tag(repo, tag_name);
                let normalized_tag = raw_tag.map(|t| {
                    if repo.eq_ignore_ascii_case("duplicati/duplicati") {
                        t.split('_').next().unwrap_or(t)
                    } else {
                        t
                    }
                });
                let Some(ver) = normalized_tag.and_then(normalize_discovered_target_version) else {
                    continue;
                };
                candidate_versions.push(ver);
            }

            let ts = cli_github_release_timestamp(rel);
            for ver in candidate_versions {
                let is_pre = rel_prerelease
                    || af_release::lifecycle::is_prerelease_version_for_channel_with_source(
                        &ver,
                        Some("github"),
                    );
                if is_stable && is_pre {
                    continue;
                }
                if !is_stable
                    && !cli_github_nightly_release_has_verified_host_arch_asset(
                        repo,
                        rel,
                        tag_name,
                        &ver,
                        asset_re.as_ref(),
                        host_arch,
                    )
                {
                    continue;
                }
                page_last_ver = Some(ver.clone());
                let replace = match &best {
                    None => true,
                    Some((cur, cur_pre, _)) => {
                        match compare_cli_versions_for_scheme(&ver, cur, version_scheme) {
                            std::cmp::Ordering::Greater => true,
                            std::cmp::Ordering::Equal => !is_pre && *cur_pre,
                            std::cmp::Ordering::Less => false,
                        }
                    }
                };
                if replace {
                    best = Some((ver, is_pre, ts));
                }
            }
        }

        if cli_can_stop_release_pagination_early(
            &page_items,
            best.as_ref().map(|(v, _, _)| v.as_str()),
            best.as_ref().and_then(|(_, _, ts)| *ts),
            page_last_ver.as_deref(),
            version_scheme,
        ) {
            break;
        }
        if page_len < PAGE_SIZE {
            break;
        }
    }

    let (best_ver, _, _) = best.ok_or_else(|| {
        format!(
            "no matching GitHub release found for '{}' on channel '{}'",
            repo,
            if eff_channel.is_empty() {
                "stable"
            } else {
                eff_channel.as_str()
            }
        )
    })?;
    validate_cli_discovered_version(&best_ver)
}

fn discover_cli_git_tags_for_channel(
    api_base: &str,
    repo: &str,
    repo_url: &str,
    channel: &str,
    tag_pattern: &str,
    version_scheme: &str,
) -> Result<String, String> {
    let eff_channel = channel.trim().to_ascii_lowercase();
    let is_stable = eff_channel.is_empty() || eff_channel == "stable";
    if is_stable && tag_pattern.trim().is_empty() && !repo.trim().is_empty() {
        return discover_latest_github_tag(api_base, repo, "upstream git tags", "upstream git tag");
    }

    let tag_re = if !tag_pattern.trim().is_empty() {
        Some(
            regex::Regex::new(tag_pattern.trim())
                .map_err(|e| format!("invalid tag_pattern {:?}: {e}", tag_pattern))?,
        )
    } else {
        None
    };

    let mut raw_tags: Vec<String> = Vec::new();
    if !repo.trim().is_empty() {
        let tags_url = format!("{api_base}/repos/{repo}/tags?per_page=100");
        if let Ok(body) = http_get_text(&tags_url) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
                if let Some(arr) = val.as_array() {
                    for item in arr {
                        if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                            raw_tags.push(name.to_string());
                        }
                    }
                }
            }
        }
    }
    if raw_tags.is_empty() && !repo_url.trim().is_empty() {
        ensure_safe_cli_upstream_url(repo_url)?;
        let out = std::process::Command::new("git")
            .args(["ls-remote", "--tags", "--refs", "--", repo_url])
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| format!("git ls-remote --tags failed for {repo_url}: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git ls-remote --tags returned error for {repo_url}"
            ));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            if let Some(ref_name) = line.split_whitespace().nth(1) {
                if let Some(tag) = ref_name.strip_prefix("refs/tags/") {
                    raw_tags.push(tag.to_string());
                }
            }
        }
    }

    let mut best: Option<String> = None;
    for tag in raw_tags {
        if let Some(ref re) = tag_re {
            if !re.is_match(&tag) {
                continue;
            }
        }
        let Some(ver) = normalize_discovered_target_version(&tag) else {
            continue;
        };
        if is_stable
            && af_release::lifecycle::is_prerelease_version_for_channel_with_source(
                &ver,
                Some("git_tags"),
            )
        {
            continue;
        }
        let replace = match &best {
            None => true,
            Some(cur) => {
                compare_cli_versions_for_scheme(&ver, cur, version_scheme)
                    == std::cmp::Ordering::Greater
            }
        };
        if replace {
            best = Some(ver);
        }
    }
    let best_ver = best.ok_or_else(|| {
        format!(
            "no eligible git tags found for '{}' on channel '{}'",
            if !repo.is_empty() { repo } else { repo_url },
            eff_channel
        )
    })?;
    validate_cli_discovered_version(&best_ver)
}

fn discover_cli_git_branch_commit(repo_url: &str, branch: &str) -> Result<String, String> {
    let trimmed_branch = branch.trim();
    if trimmed_branch.is_empty()
        || trimmed_branch.starts_with('-')
        || trimmed_branch.contains("..")
        || trimmed_branch
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')))
    {
        return Err(format!("invalid git update_branch {:?}", branch));
    }
    let trimmed_url = repo_url.trim();
    if !trimmed_url.starts_with("file://") && !Path::new(trimmed_url).exists() {
        ensure_safe_cli_upstream_url(trimmed_url)?;
    }
    let ref_spec = format!("refs/heads/{trimmed_branch}");
    let out = std::process::Command::new("git")
        .args(["ls-remote", "--exit-code", "--", trimmed_url, &ref_spec])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("git ls-remote failed for {trimmed_url} ({ref_spec}): {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git ls-remote failed for {trimmed_url} branch {trimmed_branch}"
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let sha = stdout
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let candidate = parts.next()?;
            let ref_name = parts.next()?;
            if ref_name == ref_spec {
                Some(candidate)
            } else {
                None
            }
        })
        .ok_or_else(|| format!("ref {ref_spec} not found in {trimmed_url}"))?;
    let lower = sha.trim().to_ascii_lowercase();
    if lower.len() != 40 || !lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid 40-char git commit SHA {:?} for {trimmed_url} ({ref_spec})",
            sha
        ));
    }
    Ok(lower)
}

fn parse_cli_os_release(path: &Path) -> Result<(String, String), String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let mut id = String::new();
    let mut id_like = String::new();
    let mut codename = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
        match k.trim() {
            "ID" => id = val.to_ascii_lowercase(),
            "ID_LIKE" => id_like = val.to_ascii_lowercase(),
            "VERSION_CODENAME" => codename = val.to_ascii_lowercase(),
            _ => {}
        }
    }
    let distro = if matches!(id.as_str(), "debian" | "ubuntu") {
        id
    } else if id_like.split_whitespace().any(|t| t == "ubuntu") {
        "ubuntu".to_string()
    } else if id_like.split_whitespace().any(|t| t == "debian") {
        "debian".to_string()
    } else {
        return Err(format!(
            "unsupported OS ID='{}' ID_LIKE='{}' in {} for apt_remote discovery",
            id,
            id_like,
            path.display()
        ));
    };
    if codename.is_empty()
        || !codename
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "missing or invalid VERSION_CODENAME in {}",
            path.display()
        ));
    }
    Ok((distro, codename))
}

fn decompress_cli_apt_index(
    suffix: &str,
    bytes: &[u8],
    max_bytes: usize,
) -> Result<String, String> {
    use std::io::Read;

    let mut out = Vec::new();
    match suffix {
        ".gz" => {
            let decoder = flate2::read::GzDecoder::new(bytes);
            decoder
                .take(max_bytes.saturating_add(1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| format!("gzip decompression failed: {e}"))?;
        }
        ".xz" => {
            let decoder = xz2::read::XzDecoder::new(bytes);
            decoder
                .take(max_bytes.saturating_add(1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| format!("xz decompression failed: {e}"))?;
        }
        "" => {
            if bytes.len() > max_bytes {
                return Err(format!("decompressed APT index exceeded {max_bytes} bytes"));
            }
            out.extend_from_slice(bytes);
        }
        other => {
            return Err(format!(
                "unsupported APT index compression suffix {other:?}"
            ));
        }
    }
    if out.len() > max_bytes {
        return Err(format!("decompressed APT index exceeded {max_bytes} bytes"));
    }
    String::from_utf8(out).map_err(|e| format!("invalid UTF-8 in decompressed APT index: {e}"))
}

fn parse_cli_deb822_max_version(
    index_text: &str,
    target_package: &str,
    deb_arch: &str,
) -> Result<String, String> {
    let mut best: Option<String> = None;
    let mut stanzas: Vec<(String, String, String)> = Vec::new();
    let mut cur_pkg = String::new();
    let mut cur_arch = String::new();
    let mut cur_ver = String::new();
    let flush = |pkg: &mut String,
                 arch: &mut String,
                 ver: &mut String,
                 out: &mut Vec<(String, String, String)>| {
        if !pkg.is_empty() && !arch.is_empty() && !ver.is_empty() {
            out.push((
                std::mem::take(pkg),
                std::mem::take(arch),
                std::mem::take(ver),
            ));
        } else {
            pkg.clear();
            arch.clear();
            ver.clear();
        }
    };

    for raw_line in index_text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            flush(&mut cur_pkg, &mut cur_arch, &mut cur_ver, &mut stanzas);
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim();
            if k.eq_ignore_ascii_case("Package") {
                cur_pkg = v.to_string();
            } else if k.eq_ignore_ascii_case("Architecture") {
                cur_arch = v.to_string();
            } else if k.eq_ignore_ascii_case("Version") {
                cur_ver = v.to_string();
            }
        }
    }
    flush(&mut cur_pkg, &mut cur_arch, &mut cur_ver, &mut stanzas);

    let require_jellyfin_server = target_package == "jellyfin";
    for (pkg_name, arch, ver) in &stanzas {
        if pkg_name != target_package {
            continue;
        }
        if arch != deb_arch && arch != "all" {
            continue;
        }
        if require_jellyfin_server
            && !stanzas
                .iter()
                .any(|(p, a, v)| p == "jellyfin-server" && a == deb_arch && v == ver)
        {
            continue;
        }
        if !af_release::lifecycle::validate_exact_apt_version(ver) {
            continue;
        }
        let replace = match &best {
            None => true,
            Some(cur) => {
                af_release::lifecycle::compare_debian_versions_str(ver, cur)
                    == std::cmp::Ordering::Greater
            }
        };
        if replace {
            best = Some(ver.clone());
        }
    }

    best.ok_or_else(|| {
        if require_jellyfin_server {
            format!(
                "jellyfin-server package matching jellyfin version is missing from APT index for architecture '{deb_arch}'"
            )
        } else {
            format!(
                "package '{target_package}' not found in APT index for architecture '{deb_arch}'"
            )
        }
    })
}

fn discover_cli_apt_remote_with_os_release(
    repo_url: &str,
    suite: &str,
    component: &str,
    apt_package: &str,
    host_arch: &str,
    os_release_path: &Path,
) -> Result<String, String> {
    let deb_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "arm" | "armv7" | "armv7l" | "armhf" => "armhf",
        other => {
            return Err(format!(
                "unsupported architecture '{other}' for apt_remote discovery"
            ));
        }
    };
    let (distro, codename) = if repo_url.contains("{distro}")
        || repo_url.contains("{codename}")
        || suite.contains("{distro}")
        || suite.contains("{codename}")
    {
        parse_cli_os_release(os_release_path)?
    } else {
        (String::new(), String::new())
    };
    let resolved_url = repo_url
        .trim()
        .trim_end_matches('/')
        .replace("{distro}", &distro)
        .replace("{codename}", &codename);
    let resolved_suite = suite
        .trim()
        .trim_matches('/')
        .replace("{distro}", &distro)
        .replace("{codename}", &codename);
    let resolved_component = component.trim().trim_matches('/');
    if resolved_url.is_empty() || resolved_suite.is_empty() || apt_package.trim().is_empty() {
        return Err("incomplete apt_remote configuration".to_string());
    }
    ensure_safe_cli_upstream_url(&resolved_url)?;

    let base_prefix = if resolved_component.is_empty() {
        format!("{resolved_url}/{resolved_suite}/Packages")
    } else {
        format!(
            "{resolved_url}/dists/{resolved_suite}/{resolved_component}/binary-{deb_arch}/Packages"
        )
    };

    const MAX_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
    let mut last_err = String::new();
    let mut index_text = None;
    for suffix in [".gz", ".xz", ""] {
        let candidate_url = format!("{base_prefix}{suffix}");
        match http_get_bytes_with_headers_bounded(
            &candidate_url,
            &[("Accept", "*/*")],
            CLI_APT_INDEX_MAX_HTTP_BYTES,
        ) {
            Ok(bytes) => {
                let decoded = decompress_cli_apt_index(suffix, &bytes, MAX_DECOMPRESSED_BYTES);
                match decoded {
                    Ok(text) => {
                        index_text = Some(text);
                        break;
                    }
                    Err(e) => last_err = e,
                }
            }
            Err(e) => last_err = e,
        }
    }
    let text = index_text
        .ok_or_else(|| format!("failed to fetch APT index under {base_prefix}: {last_err}"))?;
    let ver = parse_cli_deb822_max_version(&text, apt_package.trim(), deb_arch)?;
    validate_cli_discovered_version(&ver)
}

fn discover_cli_npm_version(
    registry_base: &str,
    package_name: &str,
    dist_tag: &str,
) -> Result<String, String> {
    let clean_pkg = package_name.trim();
    let clean_tag = dist_tag.trim();
    if clean_pkg.is_empty() || clean_tag.is_empty() || clean_tag == "latest" {
        return Err(format!(
            "invalid npm discovery configuration (package={clean_pkg:?}, dist_tag={clean_tag:?})"
        ));
    }
    let escaped_pkg = clean_pkg.replace('/', "%2F");
    let base = registry_base.trim().trim_end_matches('/');

    // Step 1: tiny dist-tags endpoint (`/-/package/<encoded>/dist-tags`)
    let tags_url = format!("{base}/-/package/{escaped_pkg}/dist-tags");
    let tags_bytes = http_get_bytes_with_headers(&tags_url, &[("Accept", "application/json")])?;
    let tags_val: serde_json::Value = serde_json::from_slice(&tags_bytes)
        .map_err(|e| format!("invalid npm dist-tags JSON from {tags_url}: {e}"))?;
    let raw_ver = tags_val
        .get(clean_tag)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("npm package '{clean_pkg}' missing dist-tag '{clean_tag}'"))?;
    let ver = validate_cli_discovered_version(raw_ver)?;

    // Step 2: single version document (`/<encoded>/<ver>`) to verify dist.integrity & dist.tarball
    let ver_url = format!("{base}/{escaped_pkg}/{ver}");
    let ver_bytes = http_get_bytes_with_headers(&ver_url, &[("Accept", "application/json")])?;
    let ver_val: serde_json::Value = serde_json::from_slice(&ver_bytes)
        .map_err(|e| format!("invalid npm version JSON from {ver_url}: {e}"))?;
    if let Some(doc_ver) = ver_val.get("version").and_then(|v| v.as_str()) {
        if doc_ver.trim() != ver {
            return Err(format!(
                "npm version document mismatch for '{clean_pkg}': expected '{ver}', got '{doc_ver}'"
            ));
        }
    }
    let dist = ver_val
        .get("dist")
        .ok_or_else(|| format!("npm package '{clean_pkg}@{ver}' missing dist metadata"))?;
    let integrity = dist
        .get("integrity")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_whitespace()))
        .ok_or_else(|| format!("npm package '{clean_pkg}@{ver}' missing dist.integrity"))?;
    if !integrity.starts_with("sha512-") && !integrity.starts_with("sha256-") {
        return Err(format!(
            "npm package '{clean_pkg}@{ver}' has unsupported dist.integrity '{integrity}'"
        ));
    }
    let tarball = dist
        .get("tarball")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("npm package '{clean_pkg}@{ver}' missing dist.tarball"))?;
    ensure_safe_cli_upstream_url(tarball)?;
    Ok(ver)
}

fn discover_cli_grafana_nightly(versions_url: &str, host_arch: &str) -> Result<String, String> {
    let grafana_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "arm" | "armv7" | "armv7l" | "armhf" => "armv7",
        other => {
            return Err(format!(
                "unsupported architecture '{other}' for Grafana nightly discovery"
            ));
        }
    };
    let clean_url = versions_url.trim().trim_end_matches('/');
    let body = http_get_text(clean_url)?;
    let val: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("invalid Grafana versions JSON: {e}"))?;
    let items = val
        .get("items")
        .and_then(|v| v.as_array())
        .or_else(|| val.as_array())
        .ok_or_else(|| "unexpected Grafana versions API JSON shape".to_string())?;

    let mut candidates: Vec<String> = Vec::new();
    for item in items {
        let is_nightly = item
            .get("channels")
            .and_then(|c| c.get("nightly"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !is_nightly {
            continue;
        }
        let Some(ver) = item
            .get("version")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !af_release::lifecycle::validate_exact_apt_version(ver)
            || validate_cli_discovered_version(ver).is_err()
        {
            continue;
        }
        if !candidates.iter().any(|v| v == ver) {
            candidates.push(ver.to_string());
        }
    }
    if candidates.is_empty() {
        return Err("no Grafana nightly version found".to_string());
    }
    candidates.sort_by(|a, b| af_release::lifecycle::compare_debian_versions_str(b, a));

    let mut last_err = String::new();
    for version in candidates.into_iter().take(5) {
        let packages_url = format!("{clean_url}/{version}/packages");
        let pkg_body = match http_get_text(&packages_url) {
            Ok(b) => b,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        let pkg_val: serde_json::Value = match serde_json::from_str(&pkg_body) {
            Ok(v) => v,
            Err(e) => {
                last_err = format!("invalid Grafana packages JSON for {version}: {e}");
                continue;
            }
        };
        let Some(pkg_items) = pkg_val
            .get("items")
            .and_then(|v| v.as_array())
            .or_else(|| pkg_val.as_array())
        else {
            last_err = format!("unexpected Grafana packages JSON shape for {version}");
            continue;
        };
        let has_deb = pkg_items.iter().any(|p| {
            let os_ok = p.get("os").and_then(|v| v.as_str()) == Some("deb");
            let arch_ok = p
                .get("arch")
                .and_then(|v| v.as_str())
                .is_some_and(|a| a.eq_ignore_ascii_case(grafana_arch));
            let sha_ok = p
                .get("sha256")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
            let url_ok = p
                .get("url")
                .and_then(|v| v.as_str())
                .is_some_and(|u| ensure_safe_cli_upstream_url(u).is_ok());
            os_ok && arch_ok && sha_ok && url_ok
        });
        if has_deb {
            return validate_cli_discovered_version(&version);
        }
        last_err = format!(
            "Grafana nightly '{version}' has no verified .deb package for arch '{grafana_arch}'"
        );
    }
    Err(if last_err.is_empty() {
        format!("no Grafana nightly version had a verified .deb for arch '{grafana_arch}'")
    } else {
        last_err
    })
}

fn decode_cli_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = [0u8; 4];
    let mut n = 0usize;
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            buf[n] = 0;
            n += 1;
            pad += 1;
        } else {
            let val = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return Err("invalid base64 character".to_string()),
            };
            if pad > 0 {
                return Err("unexpected base64 data after padding".to_string());
            }
            buf[n] = val;
            n += 1;
        }
        if n == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if pad < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if pad < 1 {
                out.push((buf[2] << 6) | buf[3]);
            }
            n = 0;
            pad = 0;
        }
    }
    if n != 0 {
        return Err("truncated base64 input".to_string());
    }
    Ok(out)
}

fn discover_cli_gitea_nightly(base_url: &str, host_arch: &str) -> Result<String, String> {
    let gitea_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "arm" | "armv7" | "armv7l" | "armhf" => "arm-6",
        other => {
            return Err(format!(
                "unsupported architecture '{other}' for Gitea nightly discovery"
            ));
        }
    };
    let url = format!(
        "{}/gitea-main-nightly-linux-{gitea_arch}.sigstore.json",
        base_url.trim().trim_end_matches('/')
    );
    let body = http_get_text(&url)?;
    let val: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| format!("invalid Gitea sigstore bundle JSON: {e}"))?;
    let raw_cert_b64 = val
        .get("verificationMaterial")
        .and_then(|vm| vm.get("certificate"))
        .and_then(|c| c.get("rawBytes"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Gitea sigstore bundle missing verificationMaterial.certificate.rawBytes".to_string()
        })?;
    let cert_der = decode_cli_base64(raw_cert_b64)
        .map_err(|e| format!("invalid base64 in Gitea sigstore certificate: {e}"))?;
    const EXPECTED_IDENTITY: &[u8] =
        b"go-gitea/gitea/.github/workflows/release-nightly.yml@refs/heads/main";
    if !cert_der
        .windows(EXPECTED_IDENTITY.len())
        .any(|w| w == EXPECTED_IDENTITY)
    {
        return Err(
            "Gitea sigstore certificate missing expected release-nightly workflow identity"
                .to_string(),
        );
    }

    let msg_digest = val
        .get("messageSignature")
        .and_then(|ms| ms.get("messageDigest"))
        .ok_or_else(|| {
            "Gitea sigstore bundle missing messageSignature.messageDigest".to_string()
        })?;
    if let Some(alg) = msg_digest.get("algorithm").and_then(|v| v.as_str()) {
        if alg != "SHA2_256" {
            return Err(format!(
                "Gitea sigstore messageDigest has unsupported algorithm '{alg}'"
            ));
        }
    }
    let digest_b64 = msg_digest
        .get("digest")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Gitea sigstore bundle missing messageSignature.messageDigest.digest".to_string()
        })?;
    let digest_bytes = decode_cli_base64(digest_b64)
        .map_err(|e| format!("invalid base64 in Gitea sigstore messageDigest: {e}"))?;
    if digest_bytes.len() != 32 {
        return Err(format!(
            "invalid Gitea sigstore messageDigest length {}",
            digest_bytes.len()
        ));
    }

    // Prefer Fulcio OIDs .1.13 (Source Repository Digest), .1.19 (v2), .1.10 (Build Signer Digest), .1.3 (Workflow SHA)
    const FULCIO_OID_13: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x0d,
    ];
    const FULCIO_OID_19: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x13,
    ];
    const FULCIO_OID_10: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x0a,
    ];
    const FULCIO_OID_3: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x03,
    ];

    let extract_der_sha40_after_oid = |oid: &[u8]| -> Option<String> {
        let pos = cert_der.windows(oid.len()).position(|w| w == oid)?;
        let mut rest = &cert_der[pos + oid.len()..];
        if rest.len() >= 3 && rest[0] == 0x01 && rest[1] == 0x01 {
            rest = &rest[3..];
        }
        let sha_bytes = if rest.len() >= 44
            && rest[0] == 0x04
            && rest[1] == 0x2a
            && rest[2] == 0x0c
            && rest[3] == 0x28
        {
            &rest[4..44]
        } else if rest.len() >= 42 && rest[0] == 0x04 && rest[1] == 0x28 {
            &rest[2..42]
        } else {
            return None;
        };
        if sha_bytes.iter().all(|b| b.is_ascii_hexdigit()) {
            std::str::from_utf8(sha_bytes)
                .ok()
                .map(|s| s.to_ascii_lowercase())
        } else {
            None
        }
    };
    let commit = [FULCIO_OID_13, FULCIO_OID_19, FULCIO_OID_10, FULCIO_OID_3]
        .into_iter()
        .find_map(extract_der_sha40_after_oid)
        .or_else(|| {
            for tag in [0x0cu8, 0x04u8] {
                for i in 0..cert_der.len().saturating_sub(42) {
                    if cert_der[i] == tag && cert_der[i + 1] == 0x28 {
                        let cand = &cert_der[i + 2..i + 42];
                        if cand.iter().all(|b| b.is_ascii_hexdigit()) {
                            if let Ok(s) = std::str::from_utf8(cand) {
                                return Some(s.to_ascii_lowercase());
                            }
                        }
                    }
                }
            }
            None
        })
        .ok_or_else(|| "Gitea sigstore certificate missing 40-hex commit SHA".to_string())?;
    validate_cli_discovered_version(&commit)
}

fn discover_cli_kasmvnc_preview_with_os_release(
    index_url: &str,
    host_arch: &str,
    os_release_path: &Path,
) -> Result<String, String> {
    let kasm_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        other => {
            return Err(format!(
                "KasmVNC preview builds support amd64 and arm64 only (host arch: {other})"
            ));
        }
    };
    if let Ok((distro, codename)) = parse_cli_os_release(os_release_path) {
        if (distro == "debian" && codename == "bullseye")
            || (distro == "ubuntu" && codename == "focal")
        {
            return Err(format!(
                "KasmVNC preview builds require OpenSSL 3 and are unsupported on {distro} {codename}"
            ));
        }
    }
    let html = http_get_text(index_url)?;
    let pattern = format!(
        r#"href=["']([^"']*?/kasmvnc/([0-9a-fA-F]{{40}})/(kasmvncserver_portable_([0-9]+\.[0-9]+\.[0-9]+)_master_([0-9a-fA-F]{{6}})_adapters_{}\.deb))["']"#,
        regex::escape(kasm_arch)
    );
    let re = regex::Regex::new(&pattern)
        .map_err(|e| format!("failed to compile KasmVNC index regex: {e}"))?;

    let mut matched: Option<(String, String, String, String)> = None;
    for caps in re.captures_iter(&html) {
        let href = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let sha40 = caps
            .get(2)
            .map(|m| m.as_str().to_ascii_lowercase())
            .unwrap_or_default();
        let filename = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        let ver = caps.get(4).map(|m| m.as_str()).unwrap_or("");
        let sha6 = caps
            .get(5)
            .map(|m| m.as_str().to_ascii_lowercase())
            .unwrap_or_default();
        if sha40.len() == 40 && sha6 == sha40[..6] {
            matched = Some((
                href.to_string(),
                sha40,
                filename.to_string(),
                ver.to_string(),
            ));
            break;
        }
    }
    let (href, sha40, filename, ver) = matched.ok_or_else(|| {
        format!("no matching KasmVNC preview portable .deb found for arch '{kasm_arch}'")
    })?;

    let deb_url = if href.starts_with("https://") || href.starts_with("http://") {
        href
    } else if href.starts_with('/') {
        let origin = if let Some(rest) = index_url
            .strip_prefix("https://")
            .or_else(|| index_url.strip_prefix("http://"))
        {
            let scheme = if index_url.starts_with("https://") {
                "https"
            } else {
                "http"
            };
            let host = rest.split('/').next().unwrap_or("");
            format!("{scheme}://{host}")
        } else {
            return Err(format!(
                "cannot resolve relative href '{href}' against '{index_url}'"
            ));
        };
        format!("{origin}{href}")
    } else {
        let base_dir = index_url
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or(index_url);
        format!("{base_dir}/{href}")
    };
    let sha_base = deb_url
        .strip_suffix(".deb")
        .ok_or_else(|| format!("unexpected KasmVNC preview URL '{deb_url}'"))?;
    let sha_url = format!("{sha_base}.sha256");
    let sha_body = http_get_text(&sha_url)?;
    let sha_valid = sha_body.lines().any(|line| {
        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next() else {
            return false;
        };
        let valid_hex = digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit());
        if !valid_hex {
            return false;
        }
        match parts.next() {
            Some(name) => {
                let clean = name.trim_start_matches('*');
                clean == filename || clean.ends_with(&format!("/{filename}"))
            }
            None => true,
        }
    });
    if !sha_valid {
        return Err(format!(
            "KasmVNC sibling .sha256 at '{sha_url}' did not contain a valid SHA-256 for '{filename}'"
        ));
    }
    validate_cli_discovered_version(&format!("{ver}-{sha40}"))
}

fn load_effective_cli_package_for_channel(
    global: &GlobalOptions,
    pkg_id: &str,
    channel: &str,
) -> Result<(af_models::Package, serde_json::Value), String> {
    let raw_spec = load_package_automation_spec(global, pkg_id)?;
    let automation: af_models::PackageAutomation = serde_json::from_value(raw_spec.clone())
        .map_err(|e| format!("invalid package_automation entry for '{pkg_id}': {e}"))?;
    let lock_name = resolve_package_lock_name(pkg_id);
    let mut pkg = af_models::Package {
        name: lock_name.to_string(),
        ..Default::default()
    };
    af_models::merge_package_automation(&mut pkg, &automation);
    af_models::apply_update_channel(&mut pkg, channel)?;
    Ok((pkg, raw_spec))
}

pub(crate) fn resolve_cli_package_channel(
    global: &GlobalOptions,
    pkg_id: &str,
    explicit_channel: Option<&str>,
) -> CliResult<String> {
    let raw_channel = if let Some(ch) = explicit_channel.map(str::trim).filter(|s| !s.is_empty()) {
        ch.to_string()
    } else if let Ok(env_ch) = std::env::var("AF_UPDATE_CHANNEL") {
        let t = env_ch.trim();
        if !t.is_empty() {
            t.to_string()
        } else {
            let lock_name = resolve_package_lock_name(pkg_id);
            candidate_cli_sqlite_dbs(global)
                .into_iter()
                .find_map(|db| {
                    query_selected_channel_from_sqlite(&db, lock_name)
                        .or_else(|| query_selected_channel_from_sqlite(&db, pkg_id))
                })
                .unwrap_or_else(|| af_models::UPDATE_CHANNEL_STABLE.to_string())
        }
    } else {
        let lock_name = resolve_package_lock_name(pkg_id);
        candidate_cli_sqlite_dbs(global)
            .into_iter()
            .find_map(|db| {
                query_selected_channel_from_sqlite(&db, lock_name)
                    .or_else(|| query_selected_channel_from_sqlite(&db, pkg_id))
            })
            .unwrap_or_else(|| af_models::UPDATE_CHANNEL_STABLE.to_string())
    };

    let normalized =
        af_models::normalize_selected_channel(&raw_channel).map_err(CliError::Validation)?;
    if normalized == af_models::UPDATE_CHANNEL_NIGHTLY {
        if let Ok(raw_spec) = load_package_automation_spec(global, pkg_id) {
            let automation: af_models::PackageAutomation = serde_json::from_value(raw_spec)
                .map_err(|e| {
                    CliError::Validation(format!(
                        "invalid package_automation entry for '{pkg_id}': {e}"
                    ))
                })?;
            if !automation
                .channels
                .contains_key(af_models::UPDATE_CHANNEL_NIGHTLY)
            {
                return Err(CliError::Validation(format!(
                    "package '{}' does not declare a 'nightly' update channel",
                    pkg_id
                )));
            }
        }
    }
    Ok(normalized.to_string())
}

fn discover_live_upstream_target_version_for_channel(
    global: &GlobalOptions,
    pkg_id: &str,
    channel: &str,
) -> Result<String, String> {
    let (pkg, raw_spec) = load_effective_cli_package_for_channel(global, pkg_id, channel)?;
    let source = pkg.update_source.trim();
    let api_base = resolve_cli_upstream_api_base(
        &raw_spec,
        "AETHERFLOW_GITHUB_API_BASE",
        "https://api.github.com",
    );
    let active_spec = pkg.active_channel_spec.as_ref();

    match source {
        "retired" => Err(format!(
            "package '{}' is retired upstream and has no active update feed",
            pkg_id
        )),
        "github" | "github_release" => {
            let repo = pkg.update_repo.trim();
            if repo.is_empty() {
                return Err(format!("missing update_repo for '{}'", pkg_id));
            }
            if resolve_package_lock_name(pkg_id).eq_ignore_ascii_case("listenarr") {
                let eff_ch = if pkg.update_channel.trim().is_empty() {
                    "prerelease"
                } else {
                    pkg.update_channel.trim()
                };
                return discover_listenarr_github_target_for_arch(
                    &api_base,
                    repo,
                    eff_ch,
                    std::env::consts::ARCH,
                );
            }
            let tag_pattern = active_spec.map(|s| s.tag_pattern.as_str()).unwrap_or("");
            let asset_pattern = active_spec.map(|s| s.asset_pattern.as_str()).unwrap_or("");
            let version_scheme = active_spec.map(|s| s.version_scheme.as_str()).unwrap_or("");
            discover_cli_github_release_for_spec(
                &api_base,
                repo,
                &pkg.update_channel,
                tag_pattern,
                asset_pattern,
                version_scheme,
            )
        }
        "git_tags" => {
            let repo = pkg.update_repo.trim();
            let repo_url = pkg.update_repo_url.trim();
            if repo.is_empty() && repo_url.is_empty() {
                return Err(format!("missing update_repo for '{}'", pkg_id));
            }
            let tag_pattern = active_spec.map(|s| s.tag_pattern.as_str()).unwrap_or("");
            let version_scheme = active_spec.map(|s| s.version_scheme.as_str()).unwrap_or("");
            discover_cli_git_tags_for_channel(
                &api_base,
                repo,
                repo_url,
                &pkg.update_channel,
                tag_pattern,
                version_scheme,
            )
        }
        "pypi" => {
            let pypi_pkg = if pkg.update_package.trim().is_empty() {
                pkg_id
            } else {
                pkg.update_package.trim()
            };
            let pypi_base =
                resolve_cli_upstream_api_base(&raw_spec, "AETHERFLOW_PYPI_API_BASE", "https://pypi.org");
            let url = format!("{pypi_base}/pypi/{pypi_pkg}/json");
            let body = http_get_text(&url)?;
            let val: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| format!("invalid PyPI JSON: {e}"))?;
            let ver = val
                .get("info")
                .and_then(|i| i.get("version"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing info.version from PyPI for {pypi_pkg}"))?;
            normalize_discovered_target_version(ver)
                .ok_or_else(|| format!("invalid PyPI version {:?} for {pypi_pkg}", ver))
        }
        "git" => {
            if pkg_id.eq_ignore_ascii_case("silo") {
                return discover_latest_silo_oci_revision(std::env::consts::ARCH);
            }
            let branch = active_spec
                .map(|s| s.update_branch.trim())
                .unwrap_or("");
            if !branch.is_empty() {
                let repo_url = if !pkg.update_repo_url.trim().is_empty() {
                    pkg.update_repo_url.trim().to_string()
                } else if !pkg.update_repo.trim().is_empty() {
                    format!("https://github.com/{}.git", pkg.update_repo.trim())
                } else {
                    return Err(format!("missing update_repo_url for '{}'", pkg_id));
                };
                return discover_cli_git_branch_commit(&repo_url, branch);
            }
            let normalize_short_sha =
                |sha: &str| normalize_discovered_target_version(sha.get(..12).unwrap_or(sha));
            if !pkg.update_repo.trim().is_empty() {
                let repo = pkg.update_repo.trim();
                let url = format!("{api_base}/repos/{repo}/commits/HEAD");
                if let Ok(body) = http_get_text(&url) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
                        if let Some(ver) = val
                            .get("sha")
                            .and_then(|v| v.as_str())
                            .and_then(normalize_short_sha)
                        {
                            return Ok(ver);
                        }
                    }
                }
            }
            let repo_url = pkg.update_repo_url.trim();
            if repo_url.is_empty() {
                return Err(format!("missing update_repo_url for '{}'", pkg_id));
            }
            let out = std::process::Command::new("git")
                .args(["ls-remote", "--", repo_url, "HEAD"])
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .map_err(|e| format!("git ls-remote failed for {repo_url}: {e}"))?;
            if !out.status.success() {
                return Err(format!("git ls-remote returned error for {repo_url}"));
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            let sha = stdout
                .split_whitespace()
                .next()
                .ok_or_else(|| format!("empty git ls-remote output for {repo_url}"))?;
            normalize_short_sha(sha)
                .ok_or_else(|| format!("invalid git commit SHA {:?} for {repo_url}", sha))
        }
        "apt" => {
            if global.root.is_some() {
                return Err(format!(
                    "live apt candidate discovery is disabled under isolated --root for '{}'",
                    pkg_id
                ));
            }
            let apt_pkg = if pkg.update_package.trim().is_empty() {
                pkg_id
            } else {
                pkg.update_package.trim()
            };
            let out = std::process::Command::new("apt-cache")
                .args(["policy", apt_pkg])
                .output()
                .map_err(|e| format!("apt-cache policy failed for {apt_pkg}: {e}"))?;
            if !out.status.success() {
                return Err(format!("apt-cache policy returned non-zero for {apt_pkg}"));
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            match af_release::lifecycle::parse_apt_policy_candidate(&stdout) {
                Some(candidate)
                    if af_release::lifecycle::validate_exact_apt_version(candidate.trim()) =>
                {
                    Ok(candidate.trim().to_string())
                }
                Some(candidate) => Err(format!(
                    "invalid apt candidate version {:?} for {apt_pkg}",
                    candidate.trim()
                )),
                None => Err(format!("no apt candidate version available for {apt_pkg}")),
            }
        }
        "apt_remote" => {
            let suite = active_spec.map(|s| s.apt_suite.as_str()).unwrap_or("");
            let component = active_spec.map(|s| s.apt_component.as_str()).unwrap_or("");
            let apt_pkg = if pkg.update_package.trim().is_empty() {
                pkg_id
            } else {
                pkg.update_package.trim()
            };
            let os_release_path = global
                .root
                .as_ref()
                .map(|r| r.join("etc/os-release"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| PathBuf::from("/etc/os-release"));
            discover_cli_apt_remote_with_os_release(
                &pkg.update_repo_url,
                suite,
                component,
                apt_pkg,
                std::env::consts::ARCH,
                &os_release_path,
            )
        }
        "npm" => {
            let npm_pkg = if pkg.update_package.trim().is_empty() {
                pkg_id
            } else {
                pkg.update_package.trim()
            };
            let dist_tag = active_spec.map(|s| s.npm_dist_tag.as_str()).unwrap_or("");
            let registry_base = resolve_cli_upstream_api_base(
                &raw_spec,
                "AETHERFLOW_NPM_REGISTRY_BASE",
                "https://registry.npmjs.org",
            );
            discover_cli_npm_version(&registry_base, npm_pkg, dist_tag)
        }
        "oci" => {
            let oci_tag = active_spec.map(|s| s.oci_tag.as_str()).unwrap_or("");
            if oci_tag.trim().is_empty() {
                return Err(format!("missing oci_tag for '{}'", pkg_id));
            }
            discover_cli_oci_image_version(
                &pkg.update_repo_url,
                oci_tag,
                std::env::consts::ARCH,
            )
        }
        "grafana" => {
            let versions_url = if pkg.update_repo_url.trim().is_empty() {
                "https://grafana.com/api/grafana/versions"
            } else {
                pkg.update_repo_url.trim()
            };
            discover_cli_grafana_nightly(versions_url, std::env::consts::ARCH)
        }
        "gitea_nightly" => {
            let base_url = pkg.update_repo_url.trim();
            if base_url.is_empty() {
                return Err(format!("missing update_repo_url for '{}'", pkg_id));
            }
            discover_cli_gitea_nightly(base_url, std::env::consts::ARCH)
        }
        "kasmvnc_preview" => {
            let index_url = pkg.update_repo_url.trim();
            if index_url.is_empty() {
                return Err(format!("missing update_repo_url for '{}'", pkg_id));
            }
            let os_release_path = global
                .root
                .as_ref()
                .map(|r| r.join("etc/os-release"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| PathBuf::from("/etc/os-release"));
            discover_cli_kasmvnc_preview_with_os_release(
                index_url,
                std::env::consts::ARCH,
                &os_release_path,
            )
        }
        "vendor" => Err(format!(
            "package '{}' uses a multi-component vendor installer and does not support exact-version updates; use reinstall or the vendor updater instead",
            pkg_id
        )),
        "pinned" => {
            let pinned = pkg.update_package.trim();
            if pinned.is_empty() {
                Err(format!(
                    "package '{}' uses a pinned upstream source with no dynamic target version",
                    pkg_id
                ))
            } else {
                normalize_discovered_target_version(pinned).ok_or_else(|| {
                    format!(
                        "package '{}' uses a pinned upstream source with no dynamic target version",
                        pkg_id
                    )
                })
            }
        }
        other => Err(format!(
            "unsupported upstream update_source {:?} for '{}'",
            other, pkg_id
        )),
    }
}

pub(crate) fn validate_cli_package_target_policy_for_channel(
    global: &GlobalOptions,
    pkg_id: &str,
    action: &str,
    target_version: Option<&str>,
    channel: &str,
) -> CliResult<()> {
    let lock_name = resolve_package_lock_name(pkg_id);
    let (source, update_package) =
        match load_effective_cli_package_for_channel(global, pkg_id, channel) {
            Ok((pkg, _)) => (pkg.update_source, pkg.update_package),
            Err(_) => resolve_cli_package_definition(global, pkg_id)
                .map(|package| (package.update_source, package.update_package))
                .unwrap_or_default(),
        };
    af_runner::validate_package_target_policy(
        lock_name,
        &source,
        &update_package,
        action,
        target_version,
    )
    .map_err(CliError::Validation)
}

pub(crate) fn resolve_cli_package_target_version_for_channel(
    global: &GlobalOptions,
    pkg_id: &str,
    explicit_target: Option<&str>,
    explicit_channel: Option<&str>,
) -> CliResult<String> {
    let channel = resolve_cli_package_channel(global, pkg_id, explicit_channel)?;

    let validate_explicit = |raw: &str, label: &str| -> CliResult<String> {
        let trimmed = raw.trim();
        if !af_release::lifecycle::validate_target_version(trimmed) {
            return Err(CliError::Validation(format!(
                "invalid {label} {:?} (must be a concrete version, commit SHA, or component manifest)",
                raw
            )));
        }
        validate_cli_package_target_policy_for_channel(
            global,
            pkg_id,
            "update",
            Some(trimmed),
            &channel,
        )?;
        Ok(trimmed.to_string())
    };

    if let Some(explicit) = explicit_target {
        return validate_explicit(explicit, "--target-version");
    }

    if let Ok(env_target) = std::env::var("AF_TARGET_VERSION") {
        if !env_target.trim().is_empty() {
            return validate_explicit(&env_target, "AF_TARGET_VERSION");
        }
    }

    let lock_name = resolve_package_lock_name(pkg_id);
    if lock_name == "threadfin" {
        return af_runner::validate_threadfin_target_policy(None)
            .map(|(version, _)| version)
            .map_err(|error| CliError::Validation(error.to_string()));
    }
    validate_cli_package_target_policy_for_channel(global, pkg_id, "update", None, &channel)?;

    for db_path in candidate_cli_sqlite_dbs(global) {
        if let Some(ver) =
            query_app_update_target_version_from_sqlite(&db_path, lock_name, &channel)
                .or_else(|| query_app_update_target_version_from_sqlite(&db_path, pkg_id, &channel))
        {
            validate_cli_package_target_policy_for_channel(
                global,
                pkg_id,
                "update",
                Some(&ver),
                &channel,
            )?;
            return Ok(ver);
        }
    }

    let discovered = discover_live_upstream_target_version_for_channel(global, pkg_id, &channel)
        .map_err(|reason| {
            CliError::PreflightOrIntegrity(format!(
                "unable to resolve upstream target version for package '{}' ({}); run an update check first to populate app_updates.latest_version or pass '--target-version <version>' explicitly when offline",
                pkg_id, reason
            ))
        })?;
    validate_cli_package_target_policy_for_channel(
        global,
        pkg_id,
        "update",
        Some(&discovered),
        &channel,
    )?;
    Ok(discovered)
}

pub(crate) fn resolve_cli_package_port(
    global: &GlobalOptions,
    pkg_id: &str,
    explicit_port: Option<i32>,
) -> Option<i32> {
    if let Some(p) = explicit_port {
        if (1024..=65535).contains(&p) {
            return Some(p);
        }
    }

    let lock_name = resolve_package_lock_name(pkg_id);
    let candidate_dbs = candidate_cli_sqlite_dbs(global);

    for db_path in &candidate_dbs {
        if let Some(p) = query_persisted_ingress_port_from_sqlite(db_path, lock_name)
            .or_else(|| query_persisted_ingress_port_from_sqlite(db_path, pkg_id))
        {
            return Some(p);
        }
    }

    if af_models::resolve_package_fs_root(global.root.as_deref()).is_none() {
        let runtime_meta = af_runner::extract_app_runtime_meta_local(lock_name);
        if (1024..=65535).contains(&runtime_meta.configured_port) {
            return Some(runtime_meta.configured_port);
        }
    }

    let def = resolve_cli_package_definition(global, pkg_id);
    if let Ok(Some(p)) = af_models::read_package_receipt_port(
        pkg_id,
        def.as_ref()
            .map(|d| d.lock_file.as_str())
            .filter(|s| !s.trim().is_empty()),
        global.root.as_deref(),
    ) {
        return Some(p);
    }

    def.map(|def| def.default_port)
        .filter(|p| (1024..=65535).contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn listenarr_cli_discovery_stops_early_on_chronological_multi_page_feed() {
        let valid_sha = format!("sha256:{}", "a".repeat(64));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let req_srv = requests.clone();
        let srv_sha = valid_sha.clone();

        let srv = std::thread::spawn(move || {
            for _ in 0..12 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                req_srv.fetch_add(1, Ordering::SeqCst);

                let base_ts = chrono::DateTime::parse_from_rfc3339("2026-11-30T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc);
                let mut items = Vec::with_capacity(100);
                for i in 0..100usize {
                    let patch = 200 - i;
                    let tag = format!("v1.10.{patch}-canary");
                    let asset_name = format!("listenarr-1.10.{patch}-canary-linux-x64.zip");
                    let ts = (base_ts - chrono::Duration::days(i as i64)).to_rfc3339();
                    items.push(serde_json::json!({
                        "tag_name": tag,
                        "prerelease": true,
                        "draft": false,
                        "created_at": ts,
                        "assets": [{
                            "name": asset_name,
                            "browser_download_url": format!("https://github.com/Listenarrs/Listenarr/releases/download/{tag}/{asset_name}"),
                            "digest": srv_sha
                        }]
                    }));
                }
                let body = serde_json::Value::Array(items).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let ver = discover_listenarr_github_target_for_arch(
            &format!("http://{addr}"),
            "Listenarrs/Listenarr",
            "prerelease",
            "x86_64",
        )
        .expect("chronological Listenarr feed must resolve without hitting MAX_PAGES");
        assert_eq!(ver, "1.10.200-canary");
        assert_eq!(
            requests.load(Ordering::SeqCst),
            1,
            "must stop early after page 1"
        );
        drop(srv);
    }

    #[test]
    fn listenarr_cli_discovery_still_fails_closed_at_max_pages_without_eligible_release() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            for _ in 0..12 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let base_ts = chrono::DateTime::parse_from_rfc3339("2026-11-30T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc);
                let items: Vec<_> = (0..100usize)
                    .map(|i| {
                        serde_json::json!({
                            "tag_name": format!("v1.0.{i}"),
                            "prerelease": false,
                            "draft": false,
                            "created_at": (base_ts - chrono::Duration::days(i as i64)).to_rfc3339(),
                            "assets": []
                        })
                    })
                    .collect();
                let body = serde_json::Value::Array(items).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let err = discover_listenarr_github_target_for_arch(
            &format!("http://{addr}"),
            "Listenarrs/Listenarr",
            "stable",
            "x86_64",
        )
        .unwrap_err();
        assert!(
            err.contains("GitHub release pagination exceeded maximum page limit (10)"),
            "unexpected error: {err}"
        );
        drop(srv);
    }

    fn spawn_cli_http_mock(
        max_reqs: usize,
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..max_reqs {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                let (code, body) = handler(path);
                let reason = if code == 200 { "OK" } else { "Not Found" };
                let resp = format!(
                    "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn cli_github_nightly_never_hits_releases_latest_and_checks_host_arch_digest() {
        let valid_sha = format!("sha256:{}", "a".repeat(64));
        let hit_latest = Arc::new(AtomicUsize::new(0));
        let hit_latest_srv = hit_latest.clone();
        let sha_srv = valid_sha.clone();

        let (base, srv) = spawn_cli_http_mock(4, move |path| {
            if path.contains("/releases/latest") {
                hit_latest_srv.fetch_add(1, Ordering::SeqCst);
                return (500, "should not query /releases/latest for nightly".into());
            }
            if path.starts_with("/repos/nzbgetcom/nzbget/releases") {
                return (
                    200,
                    serde_json::json!([
                        {
                            "tag_name": "testing",
                            "draft": false,
                            "prerelease": true,
                            "assets": [
                                {"name": "nzbget-27.0.0-testing-20261217-bin-linux.run", "digest": null},
                                {"name": "nzbget-27.0.0-testing-20261216-bin-linux.run", "digest": sha_srv}
                            ]
                        }
                    ])
                    .to_string(),
                );
            }
            (
                200,
                serde_json::json!([
                    {
                        "tag_name": "v0.2.3-nightly.26.1",
                        "draft": false,
                        "prerelease": true,
                        "assets": [
                            {"name": "mchub-v0.2.3-nightly.26.1-linux-x86_64.tar.gz", "digest": sha_srv}
                        ]
                    }
                ])
                .to_string(),
            )
        });

        let nzb = discover_cli_github_release_for_spec_for_arch(
            &base,
            "nzbgetcom/nzbget",
            "nightly",
            r"^(v[0-9]+\.[0-9]+(\.[0-9]+)?|testing)$",
            r"^nzbget-(?P<version>[0-9]+\.[0-9]+(?:\.[0-9]+)?(?:-testing-[0-9]{8})?)-bin-linux\.run$",
            "semver",
            "x86_64",
        )
        .unwrap();
        assert_eq!(nzb, "27.0.0-testing-20261216");
        assert_eq!(hit_latest.load(Ordering::SeqCst), 0);

        let mc_ok = discover_cli_github_release_for_spec_for_arch(
            &base,
            "McEveritts/McHub",
            "nightly",
            "",
            "",
            "semver",
            "x86_64",
        )
        .unwrap();
        assert_eq!(mc_ok, "0.2.3-nightly.26.1");

        // armhf lacks host-arch asset -> fails closed
        assert!(discover_cli_github_release_for_spec_for_arch(
            &base,
            "McEveritts/McHub",
            "nightly",
            "",
            "",
            "semver",
            "armhf",
        )
        .is_err());

        drop(srv);
    }

    #[test]
    fn cli_npm_grafana_kasmvnc_and_deb822_discovery_follow_channel_rules() {
        // 1. npm 2-step dist-tags + version doc
        let (npm_base, npm_srv) = spawn_cli_http_mock(2, |path| {
            if path == "/-/package/@jesec%2Fflood/dist-tags" {
                (
                    200,
                    r#"{"latest":"0.0.0-master.01f5a4a","master":"0.0.0-master.a4c37f4"}"#.into(),
                )
            } else if path == "/@jesec%2Fflood/0.0.0-master.a4c37f4" {
                (
                    200,
                    serde_json::json!({
                        "version": "0.0.0-master.a4c37f4",
                        "dist": {
                            "integrity": "sha512-xyz==",
                            "tarball": "https://registry.npmjs.org/@jesec/flood/-/flood-0.0.0-master.a4c37f4.tgz"
                        }
                    })
                    .to_string(),
                )
            } else {
                (404, "not found".into())
            }
        });
        assert_eq!(
            discover_cli_npm_version(&npm_base, "@jesec/flood", "master").unwrap(),
            "0.0.0-master.a4c37f4"
        );
        assert!(discover_cli_npm_version(&npm_base, "@jesec/flood", "latest").is_err());
        drop(npm_srv);

        // 2. Grafana Debian ordering + fallback
        let valid_sha = "d".repeat(64);
        let (gf_base, gf_srv) = spawn_cli_http_mock(3, move |path| {
            if path == "/api/grafana/versions" {
                (
                    200,
                    serde_json::json!({
                        "items": [
                            {"version": "13.4.0-49939552719", "channels": {"nightly": true}},
                            {"version": "13.4.0-49950000000", "channels": {"nightly": true}},
                            {"version": "13.5.0-1", "channels": {"nightly": true}}
                        ]
                    })
                    .to_string(),
                )
            } else if path == "/api/grafana/versions/13.5.0-1/packages" {
                (200, r#"{"items":[]}"#.into())
            } else if path == "/api/grafana/versions/13.4.0-49950000000/packages" {
                (
                    200,
                    serde_json::json!({
                        "items": [{
                            "os": "deb",
                            "arch": "amd64",
                            "sha256": valid_sha,
                            "url": "https://dl.grafana.com/oss/release/grafana_13.4.0-49950000000_amd64.deb"
                        }]
                    })
                    .to_string(),
                )
            } else {
                (404, "not found".into())
            }
        });
        assert_eq!(
            discover_cli_grafana_nightly(&format!("{gf_base}/api/grafana/versions"), "x86_64")
                .unwrap(),
            "13.4.0-49950000000"
        );
        drop(gf_srv);

        // 3. KasmVNC sibling .sha256 (not .deb.sha256) + bullseye/focal rejection
        let sha40 = "427f1df01244e072da1e606c1497a2596e9e5081";
        let deb_name = format!(
            "kasmvncserver_portable_1.5.3_master_{}_adapters_amd64.deb",
            &sha40[..6]
        );
        let sha_path = format!(
            "/kasmvnc/{sha40}/kasmvncserver_portable_1.5.3_master_{}_adapters_amd64.sha256",
            &sha40[..6]
        );
        let html = format!(r#"<a href="/kasmvnc/{sha40}/{deb_name}">amd64</a>"#);
        let sha_body = format!("{}  {deb_name}\n", "e".repeat(64));
        let (kasm_base, kasm_srv) = spawn_cli_http_mock(2, move |path| {
            if path == "/kasmvnc/preview-builds/index.html" {
                (200, html.clone())
            } else if path == sha_path {
                (200, sha_body.clone())
            } else {
                (404, "not found".into())
            }
        });
        let os_ok = std::env::temp_dir().join(format!("af-cli-osok-{}", uuid::Uuid::new_v4()));
        std::fs::write(&os_ok, "ID=debian\nVERSION_CODENAME=bookworm\n").unwrap();
        assert_eq!(
            discover_cli_kasmvnc_preview_with_os_release(
                &format!("{kasm_base}/kasmvnc/preview-builds/index.html"),
                "x86_64",
                &os_ok,
            )
            .unwrap(),
            format!("1.5.3-{sha40}")
        );
        let os_bull = std::env::temp_dir().join(format!("af-cli-osbull-{}", uuid::Uuid::new_v4()));
        std::fs::write(&os_bull, "ID=debian\nVERSION_CODENAME=bullseye\n").unwrap();
        assert!(discover_cli_kasmvnc_preview_with_os_release(
            &format!("{kasm_base}/kasmvnc/preview-builds/index.html"),
            "x86_64",
            &os_bull,
        )
        .unwrap_err()
        .contains("OpenSSL 3"));
        let _ = std::fs::remove_file(&os_ok);
        let _ = std::fs::remove_file(&os_bull);
        drop(kasm_srv);

        // 4. deb822 CRLF + Jellyfin matching jellyfin-server version check
        let crlf_index = "Package: jellyfin\r\nArchitecture: all\r\nVersion: 2026121421+deb12\r\n\r\nPackage: jellyfin-server\r\nArchitecture: amd64\r\nVersion: 2026121421+deb12\r\n";
        assert_eq!(
            parse_cli_deb822_max_version(crlf_index, "jellyfin", "amd64").unwrap(),
            "2026121421+deb12"
        );
        assert!(parse_cli_deb822_max_version(crlf_index, "jellyfin", "armhf").is_err());
    }

    #[test]
    fn cli_servarr_nightly_accepts_only_develop_or_non_prerelease_stable_branch() {
        let valid_sha = format!("sha256:{}", "a".repeat(64));
        let make_rel = |version: &str, prerelease: bool, asset_name: &str| {
            serde_json::json!({
                "tag_name": format!("v{version}"),
                "prerelease": prerelease,
                "draft": false,
                "assets": [{
                    "name": asset_name,
                    "digest": valid_sha
                }]
            })
        };

        for (repo, title, stable_branch, wrong_stable_branch) in [
            ("Sonarr/Sonarr", "Sonarr", "main", "master"),
            ("Radarr/Radarr", "Radarr", "master", "main"),
            ("Lidarr/Lidarr", "Lidarr", "master", "main"),
            ("Prowlarr/Prowlarr", "Prowlarr", "master", "main"),
        ] {
            let ver = "4.0.15.3000";
            let tag = format!("v{ver}");
            let asset = |branch: &str| format!("{title}.{branch}.{ver}.linux-x64.tar.gz");

            // Prerelease with only `plugins` or `nightly` asset -> rejected
            assert!(
                !cli_github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_rel(ver, true, &asset("plugins")),
                    &tag,
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject plugins prerelease"
            );
            assert!(
                !cli_github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_rel(ver, true, &asset("nightly")),
                    &tag,
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject nightly-branch prerelease"
            );

            // `develop` prerelease -> accepted
            assert!(
                cli_github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_rel(ver, true, &asset("develop")),
                    &tag,
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must accept develop prerelease"
            );

            // Stable-branch asset on a non-prerelease -> accepted
            assert!(
                cli_github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_rel(ver, false, &asset(stable_branch)),
                    &tag,
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must accept {stable_branch} on non-prerelease"
            );

            // Stable-branch asset on a prerelease -> rejected
            assert!(
                !cli_github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_rel(ver, true, &asset(stable_branch)),
                    &tag,
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject {stable_branch} on prerelease"
            );

            // Wrong app's stable branch on a non-prerelease -> rejected
            assert!(
                !cli_github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_rel(ver, false, &asset(wrong_stable_branch)),
                    &tag,
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject wrong stable branch {wrong_stable_branch}"
            );
        }

        // End-to-end CLI nightly discovery ignores higher plugins/nightly/prerelease-master
        // releases and picks the eligible develop build.
        let sha_srv = valid_sha.clone();
        let (base, srv) = spawn_cli_http_mock(2, move |path| {
            if path.starts_with("/repos/Radarr/Radarr/releases/latest") {
                return (
                    200,
                    serde_json::json!({"tag_name": "v5.18.4.9674"}).to_string(),
                );
            }
            (
                200,
                serde_json::json!([
                    {
                        "tag_name": "v5.20.0.9902",
                        "prerelease": true,
                        "draft": false,
                        "assets": [{
                            "name": "Radarr.plugins.5.20.0.9902.linux-core-x64.tar.gz",
                            "digest": sha_srv
                        }]
                    },
                    {
                        "tag_name": "v5.20.0.9901",
                        "prerelease": true,
                        "draft": false,
                        "assets": [{
                            "name": "Radarr.nightly.5.20.0.9901.linux-core-x64.tar.gz",
                            "digest": sha_srv
                        }]
                    },
                    {
                        "tag_name": "v5.20.0.9900",
                        "prerelease": true,
                        "draft": false,
                        "assets": [{
                            "name": "Radarr.master.5.20.0.9900.linux-core-x64.tar.gz",
                            "digest": sha_srv
                        }]
                    },
                    {
                        "tag_name": "v5.19.1.9800",
                        "prerelease": true,
                        "draft": false,
                        "assets": [{
                            "name": "Radarr.develop.5.19.1.9800.linux-core-x64.tar.gz",
                            "digest": sha_srv
                        }]
                    },
                    {
                        "tag_name": "v5.18.4.9674",
                        "prerelease": false,
                        "draft": false,
                        "assets": [{
                            "name": "Radarr.master.5.18.4.9674.linux-core-x64.tar.gz",
                            "digest": sha_srv
                        }]
                    }
                ])
                .to_string(),
            )
        });

        let nightly_ver = discover_cli_github_release_for_spec_for_arch(
            &base,
            "Radarr/Radarr",
            "nightly",
            "",
            "",
            "semver",
            "x86_64",
        )
        .unwrap();
        assert_eq!(nightly_ver, "5.19.1.9800");

        let stable_ver = discover_cli_github_release_for_spec_for_arch(
            &base,
            "Radarr/Radarr",
            "stable",
            "",
            "",
            "semver",
            "x86_64",
        )
        .unwrap();
        assert_eq!(stable_ver, "5.18.4.9674");

        drop(srv);
    }

    #[test]
    fn cli_apt_in_process_decompression_handles_large_gzip_and_xz_and_enforces_limit() {
        // Build a >1 MiB decompressed deb822 payload (far larger than the 64 KiB pipe buffer).
        let stanza = "Package: grafana\nArchitecture: amd64\nVersion: 13.4.0\nDescription: AetherFlow test stanza padding line for large index\n\n";
        let repeat_count = (1_200_000 / stanza.len()) + 1;
        let payload = stanza.repeat(repeat_count);
        assert!(payload.len() > 1024 * 1024);

        let mut gz_encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz_encoder.write_all(payload.as_bytes()).unwrap();
        let gz_bytes = gz_encoder.finish().unwrap();

        let mut xz_encoder = xz2::write::XzEncoder::new(Vec::new(), 1);
        xz_encoder.write_all(payload.as_bytes()).unwrap();
        let xz_bytes = xz_encoder.finish().unwrap();

        let gz_decoded = decompress_cli_apt_index(".gz", &gz_bytes, payload.len())
            .expect("gzip >1 MiB must decode");
        assert_eq!(gz_decoded, payload);

        let xz_decoded = decompress_cli_apt_index(".xz", &xz_bytes, payload.len())
            .expect("xz >1 MiB must decode");
        assert_eq!(xz_decoded, payload);

        // Enforce byte limit strictly (payload.len() - 1 must fail)
        let gz_err = decompress_cli_apt_index(".gz", &gz_bytes, payload.len() - 1).unwrap_err();
        assert!(
            gz_err.contains("exceeded"),
            "expected gzip limit error, got: {gz_err}"
        );

        let xz_err = decompress_cli_apt_index(".xz", &xz_bytes, payload.len() - 1).unwrap_err();
        assert!(
            xz_err.contains("exceeded"),
            "expected xz limit error, got: {xz_err}"
        );

        // Smaller cap (e.g. 64 KiB) also stops cleanly without decoding the full stream
        assert!(decompress_cli_apt_index(".gz", &gz_bytes, 64 * 1024)
            .unwrap_err()
            .contains("exceeded"));
        assert!(decompress_cli_apt_index(".xz", &xz_bytes, 64 * 1024)
            .unwrap_err()
            .contains("exceeded"));

        // Corrupt compressed bytes fail cleanly
        assert!(decompress_cli_apt_index(".gz", b"not-valid-gzip", 1024).is_err());
        assert!(decompress_cli_apt_index(".xz", b"not-valid-xz", 1024).is_err());
    }

    #[test]
    fn cli_bitmagnet_and_homebox_nightly_host_arch_digest_arms() {
        let valid_sha = format!("sha256:{}", "b".repeat(64));

        // Direct unit checks for bitmagnet-io/bitmagnet arm
        let bm_empty = serde_json::json!({
            "tag_name": "v0.10.2-beta.1",
            "prerelease": true,
            "draft": false,
            "assets": []
        });
        assert!(!cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_empty,
            "v0.10.2-beta.1",
            "0.10.2-beta.1",
            None,
            "x86_64",
        ));

        let bm_pre_no_digest = serde_json::json!({
            "tag_name": "v0.10.1-beta.3",
            "prerelease": true,
            "draft": false,
            "assets": [
                {"name": "bitmagnet_0.10.1-beta.3_linux_x86_64.tar.gz", "digest": null},
                {"name": "bitmagnet_0.10.1-beta.3_checksums.txt", "digest": null}
            ]
        });
        assert!(!cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_pre_no_digest,
            "v0.10.1-beta.3",
            "0.10.1-beta.3",
            None,
            "x86_64",
        ));

        let bm_arm64_only = serde_json::json!({
            "tag_name": "v0.10.1-beta.2",
            "prerelease": true,
            "draft": false,
            "assets": [
                {"name": "bitmagnet_0.10.1-beta.2_linux_arm64.tar.gz", "digest": valid_sha}
            ]
        });
        assert!(!cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_arm64_only,
            "v0.10.1-beta.2",
            "0.10.1-beta.2",
            None,
            "x86_64",
        ));
        assert!(cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_arm64_only,
            "v0.10.1-beta.2",
            "0.10.1-beta.2",
            None,
            "aarch64",
        ));

        let bm_stable_checksums = serde_json::json!({
            "tag_name": "v0.10.0",
            "prerelease": false,
            "draft": false,
            "assets": [
                {"name": "bitmagnet_0.10.0_linux_x86_64.tar.gz", "digest": null},
                {"name": "bitmagnet_0.10.0_linux_arm.tar.gz", "digest": null},
                {"name": "bitmagnet_0.10.0_checksums.txt", "digest": null}
            ]
        });
        assert!(cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_stable_checksums,
            "v0.10.0",
            "0.10.0",
            None,
            "x86_64",
        ));
        assert!(cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_stable_checksums,
            "v0.10.0",
            "0.10.0",
            None,
            "armhf",
        ));
        assert!(!cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_stable_checksums,
            "v0.10.0",
            "0.10.0",
            None,
            "riscv64",
        ));

        let bm_stable_no_checksums = serde_json::json!({
            "tag_name": "v0.10.0",
            "prerelease": false,
            "draft": false,
            "assets": [
                {"name": "bitmagnet_0.10.0_linux_x86_64.tar.gz", "digest": null}
            ]
        });
        assert!(!cli_github_nightly_release_has_verified_host_arch_asset(
            "bitmagnet-io/bitmagnet",
            &bm_stable_no_checksums,
            "v0.10.0",
            "0.10.0",
            None,
            "x86_64",
        ));

        // Direct unit checks for sysadminsmedia/homebox arm
        let hb_empty = serde_json::json!({
            "tag_name": "v0.22.0-rc.1",
            "prerelease": true,
            "draft": false,
            "assets": []
        });
        assert!(!cli_github_nightly_release_has_verified_host_arch_asset(
            "sysadminsmedia/homebox",
            &hb_empty,
            "v0.22.0-rc.1",
            "0.22.0-rc.1",
            None,
            "x86_64",
        ));

        let hb_rc = serde_json::json!({
            "tag_name": "v0.27.2-rc.1",
            "prerelease": true,
            "draft": false,
            "assets": [
                {"name": "homebox_Linux_x86_64.tar.gz", "digest": valid_sha},
                {"name": "homebox_Linux_arm64.tar.gz", "digest": valid_sha},
                {"name": "homebox_Linux_riscv64.tar.gz", "digest": valid_sha}
            ]
        });
        for arch in ["x86_64", "aarch64", "riscv64"] {
            assert!(
                cli_github_nightly_release_has_verified_host_arch_asset(
                    "sysadminsmedia/homebox",
                    &hb_rc,
                    "v0.27.2-rc.1",
                    "0.27.2-rc.1",
                    None,
                    arch,
                ),
                "homebox must accept {arch}"
            );
        }
        assert!(!cli_github_nightly_release_has_verified_host_arch_asset(
            "sysadminsmedia/homebox",
            &hb_rc,
            "v0.27.2-rc.1",
            "0.27.2-rc.1",
            None,
            "armv7l",
        ));

        // End-to-end CLI discovery across nightly & stable for both repos
        let sha_srv = valid_sha.clone();
        let (base, srv) = spawn_cli_http_mock(6, move |path| {
            if path.starts_with("/repos/bitmagnet-io/bitmagnet/releases/latest") {
                return (
                    200,
                    serde_json::json!({
                        "tag_name": "v0.10.0",
                        "prerelease": false,
                        "draft": false,
                        "assets": [
                            {"name": "bitmagnet_0.10.0_linux_x86_64.tar.gz", "digest": null},
                            {"name": "bitmagnet_0.10.0_checksums.txt", "digest": null}
                        ]
                    })
                    .to_string(),
                );
            }
            if path.starts_with("/repos/bitmagnet-io/bitmagnet/releases") {
                return (
                    200,
                    serde_json::json!([
                        {"tag_name": "v0.10.2-beta.1", "prerelease": true, "draft": false,
                         "assets": []},
                        {"tag_name": "v0.10.1-beta.2", "prerelease": true, "draft": false,
                         "assets": [{"name": "bitmagnet_0.10.1-beta.2_linux_arm64.tar.gz", "digest": sha_srv}]},
                        {"tag_name": "v0.10.1-beta.1", "prerelease": true, "draft": false,
                         "assets": [{"name": "bitmagnet_0.10.1-beta.1_linux_x86_64.tar.gz", "digest": sha_srv}]},
                        {"tag_name": "v0.10.0", "prerelease": false, "draft": false,
                         "assets": [
                             {"name": "bitmagnet_0.10.0_linux_x86_64.tar.gz", "digest": null},
                             {"name": "bitmagnet_0.10.0_checksums.txt", "digest": null}
                         ]}
                    ])
                    .to_string(),
                );
            }
            (
                200,
                serde_json::json!([
                    {"tag_name": "v0.28.0-rc.1", "prerelease": true, "draft": false,
                     "assets": []},
                    {"tag_name": "v0.27.2-rc.2", "prerelease": true, "draft": false,
                     "assets": [{"name": "homebox_Linux_arm64.tar.gz", "digest": sha_srv}]},
                    {"tag_name": "v0.27.2-rc.1", "prerelease": true, "draft": false,
                     "assets": [{"name": "homebox_Linux_x86_64.tar.gz", "digest": sha_srv}]}
                ])
                .to_string(),
            )
        });

        let bm_tag_pat = r"^v[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$";
        assert_eq!(
            discover_cli_github_release_for_spec_for_arch(
                &base,
                "bitmagnet-io/bitmagnet",
                "nightly",
                bm_tag_pat,
                "",
                "semver",
                "x86_64",
            )
            .unwrap(),
            "0.10.1-beta.1"
        );
        assert_eq!(
            discover_cli_github_release_for_spec_for_arch(
                &base,
                "bitmagnet-io/bitmagnet",
                "nightly",
                bm_tag_pat,
                "",
                "semver",
                "aarch64",
            )
            .unwrap(),
            "0.10.1-beta.2"
        );
        assert_eq!(
            discover_cli_github_release_for_spec_for_arch(
                &base,
                "bitmagnet-io/bitmagnet",
                "stable",
                "",
                "",
                "semver",
                "x86_64",
            )
            .unwrap(),
            "0.10.0"
        );

        let hb_tag_pat = r"^v[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$";
        assert_eq!(
            discover_cli_github_release_for_spec_for_arch(
                &base,
                "sysadminsmedia/homebox",
                "nightly",
                hb_tag_pat,
                "",
                "semver",
                "x86_64",
            )
            .unwrap(),
            "0.27.2-rc.1"
        );
        assert_eq!(
            discover_cli_github_release_for_spec_for_arch(
                &base,
                "sysadminsmedia/homebox",
                "nightly",
                hb_tag_pat,
                "",
                "semver",
                "aarch64",
            )
            .unwrap(),
            "0.27.2-rc.2"
        );
        assert!(discover_cli_github_release_for_spec_for_arch(
            &base,
            "sysadminsmedia/homebox",
            "nightly",
            hb_tag_pat,
            "",
            "semver",
            "armv7l",
        )
        .is_err());

        drop(srv);
    }
}
