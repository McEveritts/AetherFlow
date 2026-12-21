use super::*;
use base64::Engine as _;
use std::io::Read as _;

const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const UPSTREAM_OVERALL_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_APT_COMPRESSED_BYTES: usize = 16 * 1024 * 1024;
const MAX_APT_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
const MAX_NPM_METADATA_BYTES: usize = 16 * 1024 * 1024;
const MAX_OCI_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_GRAFANA_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SIGSTORE_BUNDLE_BYTES: usize = 1024 * 1024;
const MAX_KASMVNC_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_KASMVNC_SHA256_BYTES: usize = 64 * 1024;

pub(in crate::workers) fn validate_discovered_version(raw: &str) -> anyhow::Result<String> {
    let v = raw.trim();
    anyhow::ensure!(!v.is_empty(), "discovered version is empty");
    anyhow::ensure!(
        v.len() <= 128,
        "discovered version exceeds 128 character limit ({} chars)",
        v.len()
    );
    anyhow::ensure!(
        af_release::lifecycle::validate_single_version_token(v),
        "discovered version {:?} failed strict token validation",
        v
    );
    Ok(v.to_string())
}

fn ensure_safe_upstream_url(raw_url: &str) -> anyhow::Result<reqwest::Url> {
    let parsed =
        reqwest::Url::parse(raw_url.trim()).map_err(|e| anyhow::anyhow!("invalid URL: {e}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme == "https" {
        anyhow::ensure!(
            parsed.host_str().is_some_and(|h| !h.is_empty()),
            "upstream URL missing host"
        );
        return Ok(parsed);
    }
    #[cfg(test)]
    if scheme == "http" {
        let host = parsed
            .host_str()
            .unwrap_or("")
            .trim_start_matches('[')
            .trim_end_matches(']');
        if matches!(host, "127.0.0.1" | "::1" | "localhost") {
            return Ok(parsed);
        }
    }
    anyhow::bail!(
        "refusing non-HTTPS upstream URL scheme {:?}",
        parsed.scheme()
    );
}

async fn fetch_bounded_upstream(
    client: &reqwest::Client,
    url: &str,
    extra_headers: &[(&str, &str)],
    bearer_token: Option<&str>,
    max_bytes: usize,
) -> anyhow::Result<(reqwest::StatusCode, reqwest::header::HeaderMap, Vec<u8>)> {
    let parsed = ensure_safe_upstream_url(url)?;
    tokio::time::timeout(UPSTREAM_OVERALL_TIMEOUT, async {
        let mut req = client
            .get(parsed)
            .timeout(UPSTREAM_OVERALL_TIMEOUT)
            .header("User-Agent", "AetherFlow-Updater");
        if let Some(tok) = bearer_token {
            req = req.bearer_auth(tok);
        }
        for (name, val) in extra_headers {
            req = req.header(*name, *val);
        }
        let mut resp = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, req.send())
            .await
            .map_err(|_| anyhow::anyhow!("upstream connect/headers timed out for {url}"))??;
        ensure_safe_upstream_url(resp.url().as_str())?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            anyhow::ensure!(
                body.len().saturating_add(chunk.len()) <= max_bytes,
                "upstream response from {url} exceeded {max_bytes} byte limit"
            );
            body.extend_from_slice(&chunk);
        }
        Ok((status, headers, body))
    })
    .await
    .map_err(|_| anyhow::anyhow!("upstream request timed out for {url}"))?
}

fn parse_last_modified_rfc3339(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())?
        .trim();
    chrono::DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc).to_rfc3339())
}

fn compare_versions_for_channel_scheme(a: &str, b: &str, scheme: &str) -> std::cmp::Ordering {
    match scheme.trim().to_ascii_lowercase().as_str() {
        "debian" | "date" => compare_debian_versions_str(a, b),
        _ => af_release::lifecycle::compare_versions(a, b),
    }
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseResponse {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    assets: Vec<GitHubReleaseAsset>,
}

/// The native feed can announce builds before the managed Linux archive is published.
/// Only offer an actionable target when the exact tag has the archive our installer uses.
pub(super) async fn confirm_servarr_archive(
    github: &reqwest::Client,
    github_base: &str,
    repo: &str,
    version: &str,
    branch: &str,
) -> anyhow::Result<String> {
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "arm" => "arm",
        _ => anyhow::bail!("No managed Servarr archive for this architecture"),
    };
    let tag = format!("v{version}");
    let url = format!(
        "{}/repos/{repo}/releases/tags/{tag}",
        github_base.trim_end_matches('/')
    );
    if is_github_api_rate_limited(github_base, "releases")
        || is_github_quota_exhausted(github_base, "releases")
    {
        anyhow::bail!("GitHub API rate limit backoff active for {repo}");
    }
    let mut response = build_github_api_get_request(github, &url, github_base)
        .send()
        .await?;
    let status = response.status();
    let headers = response.headers().clone();
    record_github_rate_limit_headers(github_base, response.url().as_str(), &headers);
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            body.len() + chunk.len() <= 2 * 1024 * 1024,
            "Release metadata is too large"
        );
        body.extend_from_slice(&chunk);
    }
    check_github_rate_limit_response(github_base, repo, status, &headers, &body)?;
    if !status.is_success() {
        anyhow::bail!("GitHub API returned {status}");
    }
    let release: GitHubReleaseResponse = serde_json::from_slice(&body)?;
    let title = repo.rsplit('/').next().unwrap_or(repo);
    let prefix = format!("https://github.com/{repo}/releases/download/{tag}/");
    let title_prefix = format!("{title}.");
    let suffixes = [
        format!(".{version}.linux-core-{arch}.tar.gz"),
        format!(".{version}.linux-{arch}.tar.gz"),
    ];
    let mut branches = release.assets.iter().filter_map(|asset| {
        if asset.browser_download_url != format!("{prefix}{}", asset.name) {
            return None;
        }
        let name = asset.name.strip_prefix(&title_prefix)?;
        suffixes
            .iter()
            .find_map(|suffix| name.strip_suffix(suffix))
            .filter(|branch| super::servarr::valid_branch(branch))
    });
    anyhow::ensure!(
        !release.draft
            && release.tag_name == tag
            && branches.next() == Some(branch)
            && branches.all(|b| b == branch),
        "Managed archive for the branch release could not be confirmed"
    );
    Ok(format!("https://github.com/{repo}/releases/tag/{tag}"))
}

#[derive(Debug, Deserialize)]
struct PyPiInfo {
    #[serde(default)]
    version: String,
    #[serde(default)]
    project_urls: Option<HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
struct PyPiResponse {
    info: PyPiInfo,
}

pub async fn detect_latest_piped_manifest() -> anyhow::Result<(String, String, String)> {
    let (fe, be, px) = tokio::try_join!(
        detect_latest_git_head("https://github.com/TeamPiped/Piped.git", "TeamPiped/Piped"),
        detect_latest_git_head(
            "https://github.com/TeamPiped/Piped-Backend.git",
            "TeamPiped/Piped-Backend"
        ),
        detect_latest_git_head(
            "https://github.com/TeamPiped/Piped-Proxy.git",
            "TeamPiped/Piped-Proxy"
        ),
    )?;
    let manifest = format!("frontend:{},backend:{},proxy:{}", fe.0, be.0, px.0);
    let oldest = [&fe.2, &be.2, &px.2]
        .into_iter()
        .min_by_key(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .unwrap()
        .clone();
    Ok((
        manifest,
        "https://github.com/TeamPiped/Piped/commits/HEAD".to_string(),
        oldest,
    ))
}

pub(super) fn normalize_update_channel(channel: &str) -> String {
    let trimmed = channel.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        "stable".to_string()
    } else {
        trimmed
    }
}

pub(super) fn resolve_git_remote_url(repo_url: &str, repo: &str) -> Option<String> {
    let url = repo_url.trim();
    if !url.is_empty() {
        return Some(url.to_string());
    }
    let slug = repo.trim();
    if !slug.is_empty() {
        return Some(format!("https://github.com/{slug}.git"));
    }
    None
}

fn extract_version_or_normalized(raw: &str) -> String {
    let version = extract_version(raw, "");
    if !version.is_empty() {
        return version;
    }
    extract_version(af_release::lifecycle::normalize_version(raw), "")
}

fn build_github_api_get_request(
    client: &reqwest::Client,
    url: &str,
    github_api_base: &str,
) -> reqwest::RequestBuilder {
    let mut req = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "AetherFlow-Updater");
    if is_trusted_github_api_url(url, github_api_base) {
        if let Ok(token) = env::var("AF_GITHUB_TOKEN").or_else(|_| env::var("GITHUB_TOKEN")) {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {trimmed}"));
            }
        }
    }
    req
}

fn check_github_rate_limit_response(
    github_api_base: &str,
    clean_repo: &str,
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    body_bytes: &[u8],
) -> anyhow::Result<()> {
    let rem_zero = headers
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim() == "0")
        .unwrap_or(false);
    let ra_hdr = headers.get("retry-after").and_then(|v| v.to_str().ok());
    let res_hdr = headers
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok());
    let rb_hdr = headers
        .get("x-ratelimit-resource")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let body_lower = String::from_utf8_lossy(body_bytes).to_ascii_lowercase();
    let has_rate_limit = body_lower.contains("rate limit")
        || body_lower.contains("secondary rate limit")
        || body_lower.contains("abuse detection")
        || body_lower.contains("too many requests");

    let is_rate_limit_resp = status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (status == reqwest::StatusCode::FORBIDDEN
            && (rem_zero || ra_hdr.is_some() || has_rate_limit));

    if !is_rate_limit_resp {
        return Ok(());
    }

    let mut cooldown = Duration::from_secs(60);
    if let Some(retry_after) = ra_hdr {
        if let Ok(secs) = retry_after.trim().parse::<u64>() {
            cooldown = Duration::from_secs(secs.clamp(1, 3600));
        }
    } else if let Some(reset) = res_hdr {
        if let Ok(reset_epoch) = reset.trim().parse::<i64>() {
            let now_epoch = Utc::now().timestamp();
            if reset_epoch > now_epoch {
                let diff = (reset_epoch - now_epoch) as u64;
                cooldown = Duration::from_secs(diff.clamp(1, 3600));
            }
        }
    }

    if let Some(res_b) = rb_hdr {
        record_github_api_rate_limit(github_api_base, res_b, cooldown);
    }
    for bucket in ["releases", "tags", "commits", "core", "default"] {
        record_github_api_rate_limit(github_api_base, bucket, cooldown);
    }

    anyhow::bail!(
        "GitHub API rate limit exceeded for {clean_repo} (status {})",
        status.as_u16()
    );
}

pub(in crate::workers) async fn detect_latest_version(
    client: &reqwest::Client,
    github_api_base: &str,
    pkg: &Package,
) -> anyhow::Result<(String, String, String)> {
    if pkg.name == "readarr" {
        let ver = if !pkg.update_package.is_empty() {
            pkg.update_package.clone()
        } else {
            "0.4.18.2805".to_string()
        };
        return Ok((ver, String::new(), Utc::now().to_rfc3339()));
    }
    if pkg.name == "threadfin" {
        let src = pkg.update_source.trim().to_ascii_lowercase();
        if src.is_empty()
            || src == "pinned"
            || af_runner::resolve_threadfin_sha256_override().is_some()
        {
            let target_ver = af_runner::resolve_threadfin_target_version();
            let release_url = format!(
                "https://github.com/Threadfin/Threadfin/releases/tag/{}",
                target_ver
            );
            return Ok((target_ver, release_url, Utc::now().to_rfc3339()));
        }
        let repo = if pkg.update_repo.trim().is_empty() {
            "Threadfin/Threadfin"
        } else {
            pkg.update_repo.trim()
        };
        return detect_latest_github_release_for_channel(
            client,
            github_api_base,
            repo,
            &pkg.update_channel,
        )
        .await;
    }
    if pkg.name == "piped"
        && pkg.update_repo == "TeamPiped/Piped"
        && (pkg.update_repo_url.is_empty()
            || pkg.update_repo_url.contains("github.com/TeamPiped/Piped"))
    {
        return detect_latest_piped_manifest().await;
    }
    if pkg.name.eq_ignore_ascii_case("silo") {
        return detect_latest_silo_oci_revision(client, env::consts::ARCH).await;
    }
    if let Some(leaving) = af_models::leaving_nightly_stable_discovery(pkg) {
        // Leaving Nightly: Stable's normal discovery would read the host's
        // nightly APT configuration, so read the declared Stable source.
        return detect_latest_leaving_nightly_stable_version(client, pkg, leaving).await;
    }
    let (update_source, apt_package) = if pkg.active_channel_spec.is_some() {
        let src = pkg.update_source.as_str();
        if src == "github_release" || src == "github" {
            ("github", pkg.update_package.as_str())
        } else {
            (src, pkg.update_package.as_str())
        }
    } else {
        effective_update_source_and_apt_package(pkg)
    };
    let spec = pkg.active_channel_spec.as_ref();
    match update_source {
        "vendor" => Ok((String::new(), String::new(), Utc::now().to_rfc3339())),
        "retired" | "legacy" | "pinned" => Ok((
            pkg.update_package.clone(),
            String::new(),
            Utc::now().to_rfc3339(),
        )),
        "pypi" => {
            let pypi_pkg = if pkg.name == "pyload" {
                "pyload-ng"
            } else if !pkg.update_package.is_empty() {
                &pkg.update_package
            } else {
                &pkg.name
            };
            detect_latest_pypi_version(client, pypi_pkg).await
        }
        "apt" => detect_latest_apt_version(apt_package).await,
        "apt_remote" => {
            let suite = spec.map(|s| s.apt_suite.as_str()).unwrap_or("");
            let component = spec.map(|s| s.apt_component.as_str()).unwrap_or("");
            let apt_pkg = if !pkg.update_package.trim().is_empty() {
                pkg.update_package.trim()
            } else {
                pkg.name.trim()
            };
            detect_latest_apt_remote_version(
                client,
                &pkg.update_repo_url,
                suite,
                component,
                apt_pkg,
                env::consts::ARCH,
                Path::new("/etc/os-release"),
            )
            .await
        }
        "npm" => {
            let npm_pkg = if !pkg.update_package.trim().is_empty() {
                pkg.update_package.trim()
            } else {
                pkg.name.trim()
            };
            let dist_tag = spec.map(|s| s.npm_dist_tag.as_str()).unwrap_or("");
            detect_latest_npm_version(client, npm_pkg, dist_tag).await
        }
        "oci" => {
            let oci_tag = spec.map(|s| s.oci_tag.as_str()).unwrap_or("");
            detect_latest_oci_image_version(
                client,
                &pkg.update_repo_url,
                oci_tag,
                &pkg.update_repo,
                env::consts::ARCH,
            )
            .await
        }
        "grafana" => {
            detect_latest_grafana_nightly_version(client, &pkg.update_repo_url, env::consts::ARCH)
                .await
        }
        "gitea_nightly" => {
            detect_latest_gitea_nightly_revision(
                client,
                &pkg.update_repo_url,
                &pkg.update_repo,
                env::consts::ARCH,
            )
            .await
        }
        "kasmvnc_preview" => {
            detect_latest_kasmvnc_preview_version(
                client,
                &pkg.update_repo_url,
                &pkg.update_repo,
                env::consts::ARCH,
            )
            .await
        }
        "github" | "github_release" => {
            if pkg.name.eq_ignore_ascii_case("listenarr") {
                detect_latest_listenarr_release_for_arch(
                    client,
                    github_api_base,
                    &pkg.update_repo,
                    &pkg.update_channel,
                    env::consts::ARCH,
                )
                .await
            } else if let Some(spec) = spec {
                detect_latest_github_release_for_spec(
                    client,
                    github_api_base,
                    &pkg.update_repo,
                    &pkg.update_channel,
                    &spec.tag_pattern,
                    &spec.asset_pattern,
                    &spec.version_scheme,
                )
                .await
            } else {
                detect_latest_github_release_for_channel(
                    client,
                    github_api_base,
                    &pkg.update_repo,
                    &pkg.update_channel,
                )
                .await
            }
        }
        "git_tags" | "git" | "git_commit" | "git_head" => {
            let repo_url =
                resolve_git_remote_url(&pkg.update_repo_url, &pkg.update_repo).unwrap_or_default();
            if update_source == "git"
                || update_source == "git_commit"
                || update_source == "git_head"
            {
                let branch = spec.map(|s| s.update_branch.as_str()).unwrap_or("");
                detect_latest_git_head_for_branch(&repo_url, &pkg.update_repo, branch).await
            } else {
                let tag_pattern = spec.map(|s| s.tag_pattern.as_str()).unwrap_or("");
                detect_latest_git_tag_for_spec(
                    &repo_url,
                    &pkg.update_repo,
                    &pkg.update_channel,
                    tag_pattern,
                )
                .await
            }
        }
        other => anyhow::bail!("unsupported update source {:?}", other),
    }
}

pub async fn detect_latest_pypi_version(
    client: &reqwest::Client,
    package_name: &str,
) -> anyhow::Result<(String, String, String)> {
    if package_name.trim().is_empty() {
        anyhow::bail!("missing PyPI package name");
    }
    let url = format!("https://pypi.org/pypi/{}/json", package_name.trim());
    let resp = client
        .get(&url)
        .header("Accept", "application/json")
        .header("User-Agent", "AetherFlow-Updater")
        .send()
        .await?;

    if !resp.status().is_success() {
        anyhow::bail!("PyPI API returned {}", resp.status());
    }

    let pypi: PyPiResponse = resp
        .json()
        .await
        .map_err(|e| anyhow::anyhow!("decode PyPI response: {}", e))?;

    let version = extract_version(&pypi.info.version, "");
    if version.is_empty() {
        anyhow::bail!("unable to parse PyPI version {:?}", pypi.info.version);
    }

    let homepage = pypi
        .info
        .project_urls
        .as_ref()
        .and_then(|urls| {
            urls.get("Homepage")
                .or_else(|| urls.get("homepage"))
                .or_else(|| urls.get("Source"))
                .or_else(|| urls.get("source"))
        })
        .cloned()
        .unwrap_or_else(|| {
            format!(
                "https://pypi.org/project/{}/{}/",
                package_name.trim(),
                version
            )
        });

    Ok((version, homepage, Utc::now().to_rfc3339()))
}

pub async fn detect_latest_git_head(
    repo_url: &str,
    repo: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_git_head_for_branch(repo_url, repo, "").await
}

pub async fn detect_latest_git_head_for_branch(
    repo_url: &str,
    repo: &str,
    branch: &str,
) -> anyhow::Result<(String, String, String)> {
    let url = resolve_git_remote_url(repo_url, repo)
        .ok_or_else(|| anyhow::anyhow!("missing repository URL"))?;
    let branch_trimmed = branch.trim();
    if !branch_trimmed.is_empty() {
        anyhow::ensure!(
            !branch_trimmed.starts_with('-')
                && !branch_trimmed.contains("..")
                && branch_trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')),
            "invalid git branch {:?}",
            branch_trimmed
        );
    }

    let cache_key = git_head_cache_key_for_branch(repo_url, repo, branch_trimmed);

    let max_cache_age = current_upstream_cache_max_age();
    if let Ok(cache) = GIT_REMOTE_HEAD_CACHE.lock() {
        if let Some((head, h_url, timestamp, observed_at)) = cache.get(&cache_key) {
            if upstream_cache_entry_age(*timestamp) <= max_cache_age {
                return Ok((head.clone(), h_url.clone(), observed_at.clone()));
            }
        }
    }

    let git_ref = if branch_trimmed.is_empty() {
        "HEAD".to_string()
    } else {
        format!("refs/heads/{branch_trimmed}")
    };

    let mut command = Command::new("git");
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.args(["ls-remote", "--exit-code", "--", &url, &git_ref]);
    let output = update_probe_output(command, Duration::from_secs(20)).await?;
    if !output.status.success() {
        anyhow::bail!(
            "git ls-remote {} failed: {}: {}",
            git_ref,
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let matched_line = if branch_trimmed.is_empty() {
        stdout.lines().next().unwrap_or_default()
    } else {
        stdout
            .lines()
            .find(|line| {
                let mut parts = line.split_whitespace();
                let _sha = parts.next();
                parts.next() == Some(git_ref.as_str())
            })
            .ok_or_else(|| anyhow::anyhow!("git ls-remote did not return ref {git_ref}"))?
    };
    let head = parse_git_head(matched_line)?;
    let release_url = if !branch_trimmed.is_empty() && !repo.trim().is_empty() {
        format!(
            "https://github.com/{}/commits/{}",
            repo.trim(),
            branch_trimmed
        )
    } else {
        let sanitized_url = sanitize_git_remote_url_for_display(&url);
        let mut clean_url = sanitized_url.trim_end_matches(".git").to_string();
        if clean_url.is_empty() && !repo.trim().is_empty() {
            clean_url = format!("https://github.com/{}", repo.trim());
        }
        let target_ref = if branch_trimmed.is_empty() {
            "HEAD"
        } else {
            branch_trimmed
        };
        format!("{clean_url}/commits/{target_ref}")
    };
    let res = (
        head,
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&release_url),
    );
    let now_rfc3339 = Utc::now().to_rfc3339();
    if let Ok(mut cache) = GIT_REMOTE_HEAD_CACHE.lock() {
        cache.insert(
            cache_key.clone(),
            (
                res.0.clone(),
                res.1.clone(),
                Instant::now(),
                now_rfc3339.clone(),
            ),
        );
    }
    Ok((res.0, res.1, now_rfc3339))
}

pub async fn detect_git_remote_head(
    repo_url: &str,
    repo: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_git_head(repo_url, repo).await
}

pub(in crate::workers) async fn detect_latest_apt_version(
    package_name: &str,
) -> anyhow::Result<(String, String, String)> {
    let mut command = Command::new("apt-cache");
    command.args(["policy", package_name]);
    let out = update_probe_output(command, Duration::from_secs(15)).await?;

    if !out.status.success() {
        anyhow::bail!(
            "apt-cache exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    if let Some(candidate) = af_release::lifecycle::parse_apt_policy_candidate(&stdout) {
        let version = candidate.trim();
        if af_release::lifecycle::validate_exact_apt_version(version) {
            return Ok((version.to_string(), String::new(), Utc::now().to_rfc3339()));
        }
        anyhow::bail!(
            "apt-cache policy returned invalid Debian candidate version '{}' for '{}'",
            version,
            package_name
        );
    }

    anyhow::bail!("candidate version not found")
}

/// Stable discovery while the installed build came from Nightly and Stable is
/// selected again (see `af_models::LeavingStableDiscovery`).
pub(in crate::workers) async fn detect_latest_leaving_nightly_stable_version(
    client: &reqwest::Client,
    pkg: &Package,
    leaving: &af_models::LeavingStableDiscovery,
) -> anyhow::Result<(String, String, String)> {
    leaving
        .validate()
        .map_err(|error| anyhow::anyhow!("{}: {error}", pkg.name))?;
    let apt_pkg = [
        leaving.update_package.trim(),
        pkg.update_package.trim(),
        pkg.name.trim(),
    ]
    .into_iter()
    .find(|candidate| !candidate.is_empty())
    .unwrap_or_default()
    .to_string();
    match leaving.update_source.as_str() {
        "apt_remote" => {
            detect_latest_apt_remote_version(
                client,
                &leaving.update_repo_url,
                &leaving.apt_suite,
                &leaving.apt_component,
                &apt_pkg,
                env::consts::ARCH,
                Path::new("/etc/os-release"),
            )
            .await
        }
        "apt" => {
            let mut command = Command::new("apt-cache");
            command.args(["madison", apt_pkg.as_str()]);
            let out = update_probe_output(command, Duration::from_secs(15)).await?;
            if !out.status.success() {
                anyhow::bail!(
                    "apt-cache madison exited with {}: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let version = parse_apt_madison_max_version(
                &String::from_utf8_lossy(&out.stdout),
                &apt_pkg,
                &leaving.apt_exclude_origins,
            )
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "no Stable '{}' package in this host's APT sources outside {}; uninstall and install to return to Stable",
                    apt_pkg,
                    leaving.apt_exclude_origins.join(", ")
                )
            })?;
            Ok((version, String::new(), Utc::now().to_rfc3339()))
        }
        other => anyhow::bail!("unsupported leaving_stable_discovery source '{other}'"),
    }
}

/// Highest valid binary-package version in `apt-cache madison <package>`
/// output, ignoring entries served from any `exclude_origins` host (or its
/// subdomains) and source-package (`Sources`) entries.
pub(in crate::workers) fn parse_apt_madison_max_version(
    output: &str,
    package: &str,
    exclude_origins: &[String],
) -> Option<String> {
    let excluded = |source: &str| {
        let Some(url) = source.split_whitespace().next() else {
            return true;
        };
        let host = url
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(url)
            .split(['/', ':'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        exclude_origins.iter().any(|origin| {
            let origin = origin.trim().to_ascii_lowercase();
            !origin.is_empty() && (host == origin || host.ends_with(&format!(".{origin}")))
        })
    };
    let mut best: Option<String> = None;
    for line in output.lines() {
        let mut fields = line.split('|').map(str::trim);
        let (Some(name), Some(version), Some(source)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if name != package
            || source.ends_with("Sources")
            || excluded(source)
            || !af_release::lifecycle::validate_exact_apt_version(version)
        {
            continue;
        }
        let replace = best.as_deref().is_none_or(|current| {
            compare_debian_versions_str(version, current) == std::cmp::Ordering::Greater
        });
        if replace {
            best = Some(version.to_string());
        }
    }
    best
}

pub async fn detect_latest_github_release(
    client: &reqwest::Client,
    github_api_base: &str,
    repo: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_github_release_for_channel(client, github_api_base, repo, "stable").await
}

pub(in crate::workers) fn parse_github_link_next_url(header_val: &str) -> Option<String> {
    for part in header_val.split(',') {
        let part = part.trim();
        if part.ends_with("rel=\"next\"") || part.contains("rel=\"next\"") {
            if let Some(start) = part.find('<') {
                if let Some(end) = part.find('>') {
                    if start < end {
                        return Some(part[start + 1..end].trim().to_string());
                    }
                }
            }
        }
    }
    None
}

fn release_timestamp(rel: &GitHubReleaseResponse) -> Option<chrono::DateTime<chrono::Utc>> {
    // GitHub orders `/repos/{owner}/{repo}/releases` newest-first by `created_at`
    // (falling back to `published_at` if only the latter is present).
    for raw in [rel.created_at.trim(), rel.published_at.trim()] {
        if !raw.is_empty() {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
                return Some(dt.with_timezone(&chrono::Utc));
            }
        }
    }
    None
}

/// Verifies that a GitHub releases page carries valid RFC 3339 timestamps in
/// newest-first order (tolerating up to 48 hours of concurrent-build jitter).
/// Returns `Some((first_ts, last_ts))` when descending chronological ordering is confirmed.
fn page_chronological_bounds(
    page: &[GitHubReleaseResponse],
) -> Option<(chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)> {
    let mut first_ts: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut last_ts: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut running_min: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut count = 0usize;
    let max_jitter = chrono::Duration::hours(48);

    for rel in page {
        if rel.draft {
            continue;
        }
        let ts = release_timestamp(rel)?;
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

/// Determines whether scanning further (older) GitHub release pages is provably unnecessary.
///
/// Only triggers on chronologically ordered newest-first pages (so unordered or
/// timestamp-less fixtures preserve full-pagination fail-closed semantics):
/// 1. At least one eligible candidate has been selected (`best_ver`, `best_ts`), AND
/// 2. Either:
///    - The page tail is at least 24 hours older than `best_ts` and the trailing eligible
///      candidate on this page is strictly lower in version than `best_ver`, OR
///    - The page tail is at least 7 days older than `best_ts` (covers sparse/mixed-prefix
///      feeds like `OutlineFoundation/outline-server` where other component tags fill the page).
fn can_stop_github_release_pagination_early(
    page: &[GitHubReleaseResponse],
    best_version: Option<&str>,
    best_ts: Option<chrono::DateTime<chrono::Utc>>,
    page_last_eligible_version: Option<&str>,
    version_scheme: &str,
) -> bool {
    let (Some(best_ver), Some(best_ts)) = (best_version, best_ts) else {
        return false;
    };
    let Some((_, last_ts)) = page_chronological_bounds(page) else {
        return false;
    };
    let age_span = best_ts.signed_duration_since(last_ts);
    if age_span >= chrono::Duration::hours(24)
        && page_last_eligible_version.is_some_and(|v| {
            compare_versions_for_channel_scheme(v, best_ver, version_scheme)
                == std::cmp::Ordering::Less
        })
    {
        return true;
    }
    age_span >= chrono::Duration::days(7)
}

async fn scan_github_releases_paginated<F>(
    client: &reqwest::Client,
    github_api_base: &str,
    clean_repo: &str,
    allow_latest_fallback: bool,
    mut on_page: F,
) -> anyhow::Result<()>
where
    F: FnMut(Vec<GitHubReleaseResponse>) -> bool,
{
    let mut current_url = format!(
        "{}/repos/{}/releases?per_page={GITHUB_RELEASE_PAGE_SIZE}",
        github_api_base.trim_end_matches('/'),
        clean_repo
    );
    let mut page_count = 0;
    const MAX_RELEASE_PAGES: usize = 10;

    while page_count < MAX_RELEASE_PAGES {
        page_count += 1;
        if is_github_api_rate_limited(github_api_base, "releases")
            || is_github_quota_exhausted(github_api_base, "releases")
        {
            anyhow::bail!("GitHub API rate limit backoff active for {clean_repo}");
        }
        let etag_key = github_etag_cache_key(github_api_base, clean_repo, &current_url);
        let cached_conditional = lookup_github_etag_cache(&etag_key);
        let mut req = build_github_api_get_request(client, &current_url, github_api_base);
        if let Some(ref cached) = cached_conditional {
            req = req.header(reqwest::header::IF_NONE_MATCH, &cached.etag);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        record_github_rate_limit_headers(github_api_base, resp.url().as_str(), &headers);

        if page_count == 1 && status == reqwest::StatusCode::NOT_FOUND && allow_latest_fallback {
            if is_github_api_rate_limited(github_api_base, "releases")
                || is_github_quota_exhausted(github_api_base, "releases")
            {
                anyhow::bail!("GitHub API rate limit backoff active for {clean_repo}");
            }
            let fb_url = format!(
                "{}/repos/{}/releases/latest",
                github_api_base.trim_end_matches('/'),
                clean_repo
            );
            let fb_etag_key = github_etag_cache_key(github_api_base, clean_repo, &fb_url);
            let fb_cached = lookup_github_etag_cache(&fb_etag_key);
            let mut fb_req = build_github_api_get_request(client, &fb_url, github_api_base);
            if let Some(ref cached) = fb_cached {
                fb_req = fb_req.header(reqwest::header::IF_NONE_MATCH, &cached.etag);
            }
            let fb_resp = fb_req.send().await?;
            let fb_status = fb_resp.status();
            let fb_headers = fb_resp.headers().clone();
            record_github_rate_limit_headers(github_api_base, fb_resp.url().as_str(), &fb_headers);
            let fb_bytes = if fb_status == reqwest::StatusCode::NOT_MODIFIED {
                let cached = fb_cached.ok_or_else(|| {
                    anyhow::anyhow!("GitHub API returned 304 without cached body")
                })?;
                let next_etag = fb_headers
                    .get(reqwest::header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
                    .unwrap_or_else(|| cached.etag.clone());
                store_github_etag_cache(fb_etag_key, next_etag, cached.body.clone(), None);
                cached.body
            } else {
                let bytes = fb_resp.bytes().await?.to_vec();
                check_github_rate_limit_response(
                    github_api_base,
                    clean_repo,
                    fb_status,
                    &fb_headers,
                    &bytes,
                )?;
                if !fb_status.is_success() {
                    anyhow::bail!("GitHub API returned {}", fb_status);
                }
                if let Some(etag) = fb_headers
                    .get(reqwest::header::ETAG)
                    .and_then(|v| v.to_str().ok())
                {
                    store_github_etag_cache(fb_etag_key, etag.to_string(), bytes.clone(), None);
                }
                bytes
            };

            if let Ok(single) = serde_json::from_slice::<GitHubReleaseResponse>(&fb_bytes) {
                let _ = on_page(vec![single]);
            }
            break;
        }

        let (body_bytes, link_hdr) = if status == reqwest::StatusCode::NOT_MODIFIED {
            let cached = cached_conditional
                .ok_or_else(|| anyhow::anyhow!("GitHub API returned 304 without cached body"))?;
            let next_etag = headers
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
                .unwrap_or_else(|| cached.etag.clone());
            let next_link = headers
                .get("link")
                .or_else(|| headers.get("Link"))
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
                .or_else(|| cached.link_header.clone());
            store_github_etag_cache(etag_key, next_etag, cached.body.clone(), next_link.clone());
            (cached.body, next_link)
        } else {
            let link_hdr = headers
                .get("link")
                .or_else(|| headers.get("Link"))
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body_bytes = resp.bytes().await?.to_vec();
            check_github_rate_limit_response(
                github_api_base,
                clean_repo,
                status,
                &headers,
                &body_bytes,
            )?;

            if !status.is_success() {
                if page_count > 1 {
                    anyhow::bail!("GitHub API returned {} on page {}", status, page_count);
                }
                anyhow::bail!("GitHub API returned {}", status);
            }

            if let Some(etag) = headers
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
            {
                store_github_etag_cache(
                    etag_key,
                    etag.to_string(),
                    body_bytes.clone(),
                    link_hdr.clone(),
                );
            }
            (body_bytes, link_hdr)
        };

        let page_releases: Vec<GitHubReleaseResponse> =
            match serde_json::from_slice::<Vec<GitHubReleaseResponse>>(&body_bytes) {
                Ok(list) => list,
                Err(_) => {
                    let single = serde_json::from_slice::<GitHubReleaseResponse>(&body_bytes)
                        .map_err(|e| anyhow::anyhow!("decode GitHub releases: {}", e))?;
                    vec![single]
                }
            };

        let page_len = page_releases.len();
        if on_page(page_releases) {
            break;
        }

        let next_from_link = link_hdr.as_deref().and_then(parse_github_link_next_url);
        let has_another_page = next_from_link.is_some() || page_len >= GITHUB_RELEASE_PAGE_SIZE;
        if page_count >= MAX_RELEASE_PAGES && has_another_page {
            anyhow::bail!(
                "GitHub release pagination exceeded maximum page limit ({}) for '{}'; refusing to cache incomplete release set",
                MAX_RELEASE_PAGES,
                clean_repo
            );
        }

        if let Some(next_url) = next_from_link {
            if let Some(request_url) =
                github_releases_next_request_url(&next_url, github_api_base, clean_repo)
            {
                current_url = request_url;
                continue;
            }
            anyhow::bail!(
                "Untrusted or cross-repository GitHub pagination Link URL '{}' for '{}'",
                sanitize_git_remote_url_for_display(&next_url),
                clean_repo
            );
        }

        if page_len >= GITHUB_RELEASE_PAGE_SIZE {
            current_url = format!(
                "{}/repos/{}/releases?per_page={GITHUB_RELEASE_PAGE_SIZE}&page={}",
                github_api_base.trim_end_matches('/'),
                clean_repo,
                page_count + 1
            );
        } else {
            break;
        }
    }

    Ok(())
}

/// Checks the in-process GitHub release cache for `cache_key`.
///
/// - Fresh entries (`age <= current_upstream_cache_max_age()`) are returned directly.
/// - Entries in `(60 s, 15 min]` during an admin update check are gated behind
///   [`try_acquire_admin_forced_refresh`]; when denied, the cached entry is
///   returned with its original `observed_at` and no error, matching the
///   background path.
/// - Cold caches and entries older than 15 minutes return `None` so the caller
///   fetches upstream normally (subject to backoff and quota exhaustion).
fn lookup_github_release_cache_or_budget_refresh(
    github_api_base: &str,
    clean_repo: &str,
    cache_key: &str,
    effective_channel: &str,
) -> Option<(String, String, String)> {
    let cached = GITHUB_RELEASE_CACHE.lock().ok().and_then(|cache| {
        cache
            .get(cache_key)
            .filter(|(ver, _, _, _)| tag_allowed_by_channel(ver, effective_channel))
            .cloned()
    })?;

    let (ver, url, timestamp, observed_at) = cached;
    let age = upstream_cache_entry_age(timestamp);
    let max_cache_age = current_upstream_cache_max_age();

    if age <= max_cache_age {
        return Some((ver, url, observed_at));
    }

    if age <= DEFAULT_UPSTREAM_CACHE_MAX_AGE {
        if let Err(denial) = try_acquire_admin_forced_refresh(github_api_base, "releases") {
            tracing::info!(
                repo = clean_repo,
                reason = denial.reason_label(),
                denial = ?denial,
                "admin forced refresh throttled by GitHub API budget; returning cached release"
            );
            return Some((ver, url, observed_at));
        }
    }

    None
}

/// Discovers the newest eligible official Listenarr release for `host_arch`.
/// Fails early before cache or network access on architectures without official assets
/// (currently Linux ARM64 and other non-x64 hosts), and requires each candidate release
/// to carry a single verified official archive asset matching the host architecture.
pub async fn detect_latest_listenarr_release_for_arch(
    client: &reqwest::Client,
    github_api_base: &str,
    repo: &str,
    channel: &str,
    host_arch: &str,
) -> anyhow::Result<(String, String, String)> {
    let asset_suffix = af_runner::listenarr_release_asset_suffix_for_arch(host_arch)
        .map_err(anyhow::Error::msg)?;
    if repo.trim().is_empty() {
        anyhow::bail!("missing GitHub repo");
    }

    let clean_repo = repo.trim();
    let effective_channel_owned = normalize_update_channel(channel);
    let effective_channel = effective_channel_owned.as_str();
    let cache_key =
        github_release_cache_key_for_channel(github_api_base, clean_repo, effective_channel);

    if let Some(cached) = lookup_github_release_cache_or_budget_refresh(
        github_api_base,
        clean_repo,
        &cache_key,
        effective_channel,
    ) {
        return Ok(cached);
    }

    if is_github_api_rate_limited(github_api_base, "releases")
        || is_github_quota_exhausted(github_api_base, "releases")
    {
        anyhow::bail!("GitHub API rate limit backoff active for {clean_repo}");
    }

    let is_stable = effective_channel == "stable";
    let mut best_candidate: Option<(String, String, bool, Option<chrono::DateTime<chrono::Utc>>)> =
        None;
    scan_github_releases_paginated(client, github_api_base, clean_repo, false, |page| {
        let mut page_last_eligible_version: Option<String> = None;
        for rel in &page {
            if rel.draft {
                continue;
            }
            if is_stable && rel.prerelease {
                continue;
            }
            let version = extract_version_or_normalized(&rel.tag_name);
            if version.is_empty() {
                continue;
            }
            if !tag_allowed_by_channel_for_source(&version, effective_channel, "github")
                || !tag_allowed_by_channel_for_source(&rel.tag_name, effective_channel, "github")
            {
                continue;
            }

            let has_checksum_companion = rel.assets.iter().any(|asset| {
                af_runner::listenarr_is_official_checksum_companion(
                    &rel.tag_name,
                    &asset.name,
                    &asset.browser_download_url,
                )
            });
            let matching_assets: Vec<&GitHubReleaseAsset> = rel
                .assets
                .iter()
                .filter(|asset| asset.name.trim().ends_with(asset_suffix))
                .collect();
            if matching_assets.len() != 1 {
                continue;
            }
            let asset = matching_assets[0];
            if !af_runner::listenarr_release_asset_is_eligible(
                &rel.tag_name,
                &asset.name,
                &asset.browser_download_url,
                asset.digest.as_deref(),
                has_checksum_companion,
                asset_suffix,
            ) {
                continue;
            }

            page_last_eligible_version = Some(version.clone());
            let html_url = if rel.html_url.trim().is_empty() {
                format!(
                    "https://github.com/{clean_repo}/releases/tag/{}",
                    rel.tag_name.trim()
                )
            } else {
                rel.html_url.clone()
            };
            let is_pre = rel.prerelease
                || !tag_allowed_by_channel_for_source(&rel.tag_name, "stable", "github");
            let ts = release_timestamp(rel);
            match &best_candidate {
                None => {
                    best_candidate = Some((version, html_url, is_pre, ts));
                }
                Some((current_ver, _, current_is_pre, _)) => {
                    let ord = af_release::lifecycle::compare_versions(&version, current_ver);
                    let should_replace = match ord {
                        std::cmp::Ordering::Greater => true,
                        std::cmp::Ordering::Equal => !is_pre && *current_is_pre,
                        std::cmp::Ordering::Less => false,
                    };
                    if should_replace {
                        best_candidate = Some((version, html_url, is_pre, ts));
                    }
                }
            }
        }
        can_stop_github_release_pagination_early(
            &page,
            best_candidate.as_ref().map(|(v, _, _, _)| v.as_str()),
            best_candidate.as_ref().and_then(|(_, _, _, ts)| *ts),
            page_last_eligible_version.as_deref(),
            "",
        )
    })
    .await?;

    let Some((version, html_url, _, _)) = best_candidate else {
        anyhow::bail!(
            "No eligible official Listenarr release found in '{}' on channel '{}' with a verified {} asset for host architecture '{}'",
            clean_repo,
            effective_channel,
            asset_suffix,
            host_arch.trim()
        );
    };

    let result = (
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&version),
        sanitize_git_remote_url_for_display(&html_url),
    );
    let now_rfc3339 = Utc::now().to_rfc3339();
    if let Ok(mut cache) = GITHUB_RELEASE_CACHE.lock() {
        cache.insert(
            cache_key.clone(),
            (
                result.0.clone(),
                result.1.clone(),
                Instant::now(),
                now_rfc3339.clone(),
            ),
        );
    }
    Ok((result.0, result.1, now_rfc3339))
}

pub async fn detect_latest_github_release_for_channel(
    client: &reqwest::Client,
    github_api_base: &str,
    repo: &str,
    channel: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_github_release_for_spec(client, github_api_base, repo, channel, "", "", "").await
}

/// Rejects Stable GitHub releases that lack the installer's expected host-arch
/// binary (e.g. Miniflux tags published before their assets are attached).
fn github_stable_release_has_required_asset(
    repo: &str,
    rel: &GitHubReleaseResponse,
    host_arch: &str,
) -> bool {
    if repo.trim().eq_ignore_ascii_case("miniflux/v2") {
        let mf_arch = match host_arch {
            "x86_64" | "amd64" => "amd64",
            "aarch64" | "arm64" => "arm64",
            _ => return false,
        };
        let expected = format!("miniflux-linux-{mf_arch}");
        return rel.assets.iter().any(|asset| asset.name.trim() == expected);
    }
    true
}

/// Verifies that a non-stable GitHub release carries an official host-arch
/// artifact with a valid `sha256:<64-hex>` GitHub asset digest before it can
/// be offered as a nightly update. Source/registry-installed repos that attach
/// zero GitHub assets (`home-assistant/core`, `thelounge/thelounge`) are exempt.
fn github_nightly_release_has_verified_host_arch_asset(
    repo: &str,
    rel: &GitHubReleaseResponse,
    version: &str,
    asset_re: Option<&Regex>,
    host_arch: &str,
) -> bool {
    let has_sha =
        |asset: &GitHubReleaseAsset| asset.digest.as_deref().is_some_and(is_sha256_digest);
    let repo_lower = repo.trim().to_ascii_lowercase();
    let tag = rel.tag_name.trim();

    match repo_lower.as_str() {
        // Installed from PyPI / npm; GitHub Releases carry zero binary assets.
        "home-assistant/core" | "thelounge/thelounge" => true,
        "seriousm4x/upsnap" => {
            let upsnap_arch = match host_arch {
                "x86_64" | "amd64" => "amd64",
                "aarch64" | "arm64" => "arm64",
                _ => return false,
            };
            let expected = format!("UpSnap_{tag}_linux_{upsnap_arch}.zip");
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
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
            let prefix = format!("{title}.");
            let suffixes = [
                format!(".{version}.linux-core-{servarr_arch}.tar.gz"),
                format!(".{version}.linux-{servarr_arch}.tar.gz"),
            ];
            let branch_allowed =
                |branch: &str| branch == "develop" || (branch == stable_branch && !rel.prerelease);
            rel.assets.iter().any(|asset| {
                has_sha(asset)
                    && asset.name.trim().strip_prefix(&prefix).is_some_and(|rest| {
                        suffixes
                            .iter()
                            .any(|suf| rest.strip_suffix(suf).is_some_and(branch_allowed))
                    })
            })
        }
        "morpheus65535/bazarr" => rel
            .assets
            .iter()
            .any(|asset| has_sha(asset) && asset.name.trim() == "bazarr.zip"),
        "adguardteam/adguardhome" => {
            let agh_arch = match host_arch {
                "x86_64" | "amd64" => "amd64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "armv7",
                _ => return false,
            };
            let expected = format!("AdGuardHome_linux_{agh_arch}.tar.gz");
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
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
            rel.assets.iter().any(|asset| {
                let name = asset.name.trim();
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
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
        "mceveritts/mchub" => {
            let mh_arch = match host_arch {
                "x86_64" | "amd64" => "x86_64",
                "aarch64" | "arm64" => "aarch64",
                _ => return false,
            };
            let expected = format!("mchub-v{version}-linux-{mh_arch}.tar.gz");
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
        "nextcloud-releases/server" => {
            let zip_name = format!("nextcloud-{version}.zip");
            let bz2_name = format!("nextcloud-{version}.tar.bz2");
            rel.assets.iter().any(|asset| {
                let name = asset.name.trim();
                has_sha(asset)
                    && (name.eq_ignore_ascii_case(&zip_name)
                        || name.eq_ignore_ascii_case(&bz2_name))
            })
        }
        "nzbgetcom/nzbget" => rel.assets.iter().any(|asset| {
            let name = asset.name.trim();
            has_sha(asset) && asset_re.is_none_or(|re| re.is_match(name))
        }),
        "ombi-app/ombi" => {
            let ombi_arch = match host_arch {
                "x86_64" | "amd64" => "x64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "arm",
                _ => return false,
            };
            let expected = format!("linux-{ombi_arch}.tar.gz");
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
        "paperless-ngx/paperless-ngx" => {
            let by_tag = format!("paperless-ngx-{tag}.tar.xz");
            let by_ver = format!("paperless-ngx-v{version}.tar.xz");
            rel.assets.iter().any(|asset| {
                let name = asset.name.trim();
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
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
        "autobrr/qui" => {
            let qui_arch = match host_arch {
                "x86_64" | "amd64" => "linux_x86_64",
                "aarch64" | "arm64" => "linux_arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "linux_arm",
                _ => return false,
            };
            let expected = format!("qui_{version}_{qui_arch}.tar.gz");
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
        "usememos/memos" => {
            let memos_arch = match host_arch {
                "x86_64" | "amd64" => "linux_amd64",
                "aarch64" | "arm64" => "linux_arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "linux_armv7",
                _ => return false,
            };
            let expected = format!("memos_{version}_{memos_arch}.tar.gz");
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
        "bitmagnet-io/bitmagnet" => {
            let bm_arch = match host_arch {
                "x86_64" | "amd64" => "x86_64",
                "aarch64" | "arm64" => "arm64",
                "arm" | "armhf" | "armv7" | "armv7l" => "arm",
                _ => return false,
            };
            let expected = format!("bitmagnet_{version}_linux_{bm_arch}.tar.gz");
            if rel
                .assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
            {
                return true;
            }
            // Stable releases (e.g. v0.10.0) may carry null GitHub asset digests and
            // are verified via their bitmagnet_<ver>_checksums.txt manifest instead.
            // Pre-releases strictly require a sha256 asset digest on the host-arch tarball.
            if rel.prerelease || version.contains('-') {
                return false;
            }
            let checksums = format!("bitmagnet_{version}_checksums.txt");
            rel.assets.iter().any(|asset| asset.name.trim() == expected)
                && rel
                    .assets
                    .iter()
                    .any(|asset| asset.name.trim() == checksums)
        }
        "sysadminsmedia/homebox" => {
            let hb_arch = match host_arch {
                "x86_64" | "amd64" => "x86_64",
                "aarch64" | "arm64" => "arm64",
                "riscv64" => "riscv64",
                _ => return false,
            };
            let expected = format!("homebox_Linux_{hb_arch}.tar.gz");
            rel.assets
                .iter()
                .any(|asset| has_sha(asset) && asset.name.trim() == expected)
        }
        "sabnzbd/sabnzbd" => {
            let by_tag = format!("SABnzbd-{tag}-src.tar.gz");
            let by_ver = format!("SABnzbd-{version}-src.tar.gz");
            rel.assets.iter().any(|asset| {
                let name = asset.name.trim();
                has_sha(asset) && (name == by_tag || name == by_ver)
            })
        }
        _ => {
            if let Some(re) = asset_re {
                rel.assets
                    .iter()
                    .any(|asset| has_sha(asset) && re.is_match(asset.name.trim()))
            } else if !rel.assets.is_empty() {
                rel.assets.iter().any(has_sha)
            } else {
                true
            }
        }
    }
}

pub async fn detect_latest_github_release_for_spec(
    client: &reqwest::Client,
    github_api_base: &str,
    repo: &str,
    channel: &str,
    tag_pattern: &str,
    asset_pattern: &str,
    version_scheme: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_github_release_for_spec_for_arch(
        client,
        github_api_base,
        repo,
        channel,
        tag_pattern,
        asset_pattern,
        version_scheme,
        env::consts::ARCH,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::workers) async fn detect_latest_github_release_for_spec_for_arch(
    client: &reqwest::Client,
    github_api_base: &str,
    repo: &str,
    channel: &str,
    tag_pattern: &str,
    asset_pattern: &str,
    version_scheme: &str,
    host_arch: &str,
) -> anyhow::Result<(String, String, String)> {
    if repo.trim().is_empty() {
        anyhow::bail!("missing GitHub repo");
    }

    let clean_repo = repo.trim();
    let effective_channel_owned = normalize_update_channel(channel);
    let effective_channel = effective_channel_owned.as_str();
    let tag_pattern_trimmed = tag_pattern.trim();
    let asset_pattern_trimmed = asset_pattern.trim();
    let scheme_trimmed = version_scheme.trim();

    let tag_re = if !tag_pattern_trimmed.is_empty() {
        Some(
            Regex::new(tag_pattern_trimmed)
                .map_err(|e| anyhow::anyhow!("invalid tag_pattern regex: {e}"))?,
        )
    } else {
        None
    };
    let asset_re = if !asset_pattern_trimmed.is_empty() {
        Some(
            Regex::new(asset_pattern_trimmed)
                .map_err(|e| anyhow::anyhow!("invalid asset_pattern regex: {e}"))?,
        )
    } else {
        None
    };
    let asset_has_version_group = asset_re
        .as_ref()
        .is_some_and(|re| re.capture_names().any(|n| n == Some("version")));

    let mut cache_key = github_release_cache_key_for_spec(
        github_api_base,
        clean_repo,
        effective_channel,
        tag_pattern_trimmed,
        asset_pattern_trimmed,
        scheme_trimmed,
    );
    if host_arch != env::consts::ARCH {
        cache_key.push_str(&format!("|arch={host_arch}"));
    }

    if let Some(cached) = lookup_github_release_cache_or_budget_refresh(
        github_api_base,
        clean_repo,
        &cache_key,
        effective_channel,
    ) {
        return Ok(cached);
    }

    if is_github_api_rate_limited(github_api_base, "releases")
        || is_github_quota_exhausted(github_api_base, "releases")
    {
        anyhow::bail!("GitHub API rate limit backoff active for {clean_repo}");
    }

    let is_stable = effective_channel == "stable";
    let allow_latest_fallback = is_stable && tag_re.is_none() && asset_re.is_none();
    let mut best_candidate: Option<(String, String, bool, Option<chrono::DateTime<chrono::Utc>>)> =
        None;
    scan_github_releases_paginated(
        client,
        github_api_base,
        clean_repo,
        allow_latest_fallback,
        |page| {
            let mut page_last_eligible_version: Option<String> = None;
            for rel in &page {
                if rel.draft {
                    continue;
                }
                if is_stable && rel.prerelease {
                    continue;
                }
                if let Some(ref re) = tag_re {
                    if !re.is_match(rel.tag_name.trim()) {
                        continue;
                    }
                }
                let Some(tag) =
                    af_release::lifecycle::github_package_release_tag(clean_repo, &rel.tag_name)
                else {
                    continue;
                };

                let version = if let Some(ref re) = asset_re {
                    if asset_has_version_group {
                        let mut best_asset_ver: Option<String> = None;
                        for asset in &rel.assets {
                            if !is_stable && !asset.digest.as_deref().is_some_and(is_sha256_digest)
                            {
                                continue;
                            }
                            if let Some(caps) = re.captures(asset.name.trim()) {
                                if let Some(m) = caps.name("version") {
                                    if let Ok(valid_ver) = validate_discovered_version(m.as_str()) {
                                        let replace = best_asset_ver.as_deref().is_none_or(|cur| {
                                            compare_versions_for_channel_scheme(
                                                &valid_ver,
                                                cur,
                                                scheme_trimmed,
                                            ) == std::cmp::Ordering::Greater
                                        });
                                        if replace {
                                            best_asset_ver = Some(valid_ver);
                                        }
                                    }
                                }
                            }
                        }
                        let Some(v) = best_asset_ver else {
                            continue;
                        };
                        v
                    } else {
                        if !rel.assets.iter().any(|a| {
                            re.is_match(a.name.trim())
                                && (is_stable || a.digest.as_deref().is_some_and(is_sha256_digest))
                        }) {
                            continue;
                        }
                        extract_version_or_normalized(tag)
                    }
                } else {
                    extract_version_or_normalized(tag)
                };

                if version.is_empty() {
                    continue;
                }
                if is_stable
                    && !github_stable_release_has_required_asset(clean_repo, rel, host_arch)
                {
                    continue;
                }
                if !is_stable && validate_discovered_version(&version).is_err() {
                    continue;
                }
                if !is_stable
                    && !github_nightly_release_has_verified_host_arch_asset(
                        clean_repo,
                        rel,
                        &version,
                        asset_re.as_ref(),
                        host_arch,
                    )
                {
                    continue;
                }

                if !tag_allowed_by_channel_for_source(&version, effective_channel, "github") {
                    continue;
                }
                if !asset_has_version_group
                    && !tag_allowed_by_channel_for_source(tag, effective_channel, "github")
                {
                    continue;
                }

                page_last_eligible_version = Some(version.clone());
                let is_pre = rel.prerelease
                    || !tag_allowed_by_channel_for_source(&version, "stable", "github")
                    || (!asset_has_version_group
                        && !tag_allowed_by_channel_for_source(tag, "stable", "github"));
                let ts = release_timestamp(rel);
                let html_url = if rel.html_url.trim().is_empty() {
                    format!(
                        "https://github.com/{clean_repo}/releases/tag/{}",
                        rel.tag_name.trim()
                    )
                } else {
                    rel.html_url.clone()
                };
                match &best_candidate {
                    None => {
                        best_candidate = Some((version, html_url, is_pre, ts));
                    }
                    Some((current_ver, _, current_is_pre, _)) => {
                        let ord = compare_versions_for_channel_scheme(
                            &version,
                            current_ver,
                            scheme_trimmed,
                        );
                        let should_replace = match ord {
                            std::cmp::Ordering::Greater => true,
                            std::cmp::Ordering::Equal => {
                                if effective_channel == "prerelease" {
                                    is_pre && !*current_is_pre
                                } else {
                                    !is_pre && *current_is_pre
                                }
                            }
                            std::cmp::Ordering::Less => false,
                        };
                        if should_replace {
                            best_candidate = Some((version, html_url, is_pre, ts));
                        }
                    }
                }
            }
            can_stop_github_release_pagination_early(
                &page,
                best_candidate.as_ref().map(|(v, _, _, _)| v.as_str()),
                best_candidate.as_ref().and_then(|(_, _, _, ts)| *ts),
                page_last_eligible_version.as_deref(),
                scheme_trimmed,
            )
        },
    )
    .await?;

    let Some((version, html_url, _, _)) = best_candidate else {
        anyhow::bail!(
            "No eligible GitHub release found for repo '{}' on channel '{}'",
            clean_repo,
            effective_channel
        );
    };

    let result = (
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&version),
        sanitize_git_remote_url_for_display(&html_url),
    );
    let now_rfc3339 = Utc::now().to_rfc3339();
    if let Ok(mut cache) = GITHUB_RELEASE_CACHE.lock() {
        cache.insert(
            cache_key.clone(),
            (
                result.0.clone(),
                result.1.clone(),
                Instant::now(),
                now_rfc3339.clone(),
            ),
        );
    }
    Ok((result.0, result.1, now_rfc3339))
}

pub fn normalize_tag_or_version_prefix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if let Some(rest) = s.strip_prefix("release-v") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix("release-") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix("release/") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('v') {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('V') {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn is_iso_or_compact_date(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() == 10 && bytes[4] == b'-' && bytes[7] == b'-' {
        let year_ok = bytes[0..4].iter().all(|b| b.is_ascii_digit());
        let month_ok = bytes[5..7].iter().all(|b| b.is_ascii_digit())
            && token[5..7]
                .parse::<u8>()
                .is_ok_and(|m| (1..=12).contains(&m));
        let day_ok = bytes[8..10].iter().all(|b| b.is_ascii_digit())
            && token[8..10]
                .parse::<u8>()
                .is_ok_and(|d| (1..=31).contains(&d));
        return year_ok && month_ok && day_ok;
    }
    if bytes.len() == 8 && bytes.iter().all(|b| b.is_ascii_digit()) {
        let month_ok = token[4..6]
            .parse::<u8>()
            .is_ok_and(|m| (1..=12).contains(&m));
        let day_ok = token[6..8]
            .parse::<u8>()
            .is_ok_and(|d| (1..=31).contains(&d));
        return month_ok && day_ok;
    }
    false
}

/// Recognizes release tags that carry an explicit underscore-delimited stable/release
/// channel label and optional build date stamp, such as `v2.4.1.2_stable_2026-11-30`.
/// Hyphens inside the date stamp are NOT SemVer prerelease delimiters.
fn is_explicit_stable_dated_tag(version_or_tag: &str) -> bool {
    let clean = af_release::lifecycle::strip_version_prefix(version_or_tag);
    let Some((core, suffix)) = clean.split_once('_') else {
        return false;
    };
    let core_segments: Vec<&str> = core.split('.').collect();
    if core_segments.len() < 2
        || core_segments
            .iter()
            .any(|seg| seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let suffix_parts: Vec<&str> = suffix.split('_').collect();
    match suffix_parts.as_slice() {
        [chan] => chan.eq_ignore_ascii_case("stable") || chan.eq_ignore_ascii_case("release"),
        [chan, date] => {
            (chan.eq_ignore_ascii_case("stable") || chan.eq_ignore_ascii_case("release"))
                && is_iso_or_compact_date(date)
        }
        _ => false,
    }
}

pub fn is_prerelease_version_for_channel(version_or_tag: &str) -> bool {
    !is_explicit_stable_dated_tag(version_or_tag)
        && af_release::lifecycle::is_prerelease_version_for_channel(version_or_tag)
}

pub fn tag_allowed_by_channel_for_source(
    version_or_tag: &str,
    channel: &str,
    update_source: &str,
) -> bool {
    let effective_channel_owned = normalize_update_channel(channel);
    let effective_channel = effective_channel_owned.as_str();

    let is_pre = !is_explicit_stable_dated_tag(version_or_tag)
        && af_release::lifecycle::is_prerelease_version_for_channel_with_source(
            version_or_tag,
            if update_source.trim().is_empty() {
                None
            } else {
                Some(update_source)
            },
        );

    if effective_channel == "stable" {
        return !is_pre;
    }
    if !is_pre {
        return true;
    }
    let lower = version_or_tag.to_ascii_lowercase();
    match effective_channel {
        "rc" => lower.contains("rc"),
        "beta" => lower.contains("beta") || lower.contains("rc"),
        "alpha" => lower.contains("alpha") || lower.contains("beta") || lower.contains("rc"),
        "nightly" => true,
        "prerelease" | "edge" | "all" => true,
        _ => lower.contains(effective_channel),
    }
}

pub fn tag_allowed_by_channel(version_or_tag: &str, channel: &str) -> bool {
    tag_allowed_by_channel_for_source(version_or_tag, channel, "")
}

pub async fn detect_latest_git_tag_for_channel(
    repo_url: &str,
    repo: &str,
    channel: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_git_tag_for_spec(repo_url, repo, channel, "").await
}

pub async fn detect_latest_git_tag_for_spec(
    repo_url: &str,
    repo: &str,
    channel: &str,
    tag_pattern: &str,
) -> anyhow::Result<(String, String, String)> {
    let clean_repo_url = resolve_git_remote_url(repo_url, repo)
        .ok_or_else(|| anyhow::anyhow!("missing repository URL"))?;
    let tag_re = if !tag_pattern.trim().is_empty() {
        Some(
            Regex::new(tag_pattern.trim())
                .map_err(|e| anyhow::anyhow!("invalid tag_pattern regex: {e}"))?,
        )
    } else {
        None
    };

    let mut command = Command::new("git");
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.args(["ls-remote", "--tags", "--refs", "--", clean_repo_url.trim()]);
    let out = update_probe_output(command, Duration::from_secs(20)).await?;

    if !out.status.success() {
        anyhow::bail!(
            "git ls-remote failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut best_allowed = String::new();
    let mut tag_count = 0usize;
    for line in stdout.lines() {
        if !line.contains("refs/tags/") {
            continue;
        }
        let Some(idx) = line.rfind('/') else {
            continue;
        };
        let ref_name = line[idx + 1..].trim();
        if let Some(ref re) = tag_re {
            if !re.is_match(ref_name) {
                continue;
            }
        }
        let version = extract_version_or_normalized(ref_name);
        if version.is_empty() {
            continue;
        }
        tag_count += 1;
        if tag_allowed_by_channel_for_source(ref_name, channel, "git")
            && tag_allowed_by_channel_for_source(&version, channel, "git")
            && (best_allowed.is_empty() || is_remote_version_newer(&best_allowed, &version))
        {
            best_allowed = version;
        }
    }

    let effective_channel = if channel.trim().is_empty() {
        "stable"
    } else {
        channel.trim()
    };

    if best_allowed.is_empty() {
        if tag_count == 0
            && (repo.trim() == "ccf-2012/seedcross"
                || clean_repo_url.contains("ccf-2012/seedcross"))
        {
            return detect_latest_git_head(&clean_repo_url, repo).await;
        }
        if tag_count > 0 {
            anyhow::bail!(
                "No stable release tags found for {} on channel {}",
                repo_url,
                effective_channel
            );
        }
        anyhow::bail!("no tags discovered");
    }

    let best_allowed = validate_discovered_version(&best_allowed)?;
    let sanitized_repo_url = sanitize_git_remote_url_for_display(&clean_repo_url);
    let mut display_url = sanitized_repo_url
        .trim()
        .trim_end_matches(".git")
        .to_string();
    if display_url.is_empty() && !repo.trim().is_empty() {
        display_url = format!("https://github.com/{}", repo.trim());
    }

    Ok((
        best_allowed,
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&format!(
            "{}/releases",
            display_url
        )),
        Utc::now().to_rfc3339(),
    ))
}

pub async fn detect_latest_git_tag(
    repo_url: &str,
    repo: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_git_tag_for_channel(repo_url, repo, "stable").await
}

fn verify_sha256_bytes(bytes: &[u8], expected_digest: &str, label: &str) -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    let expected_hex = expected_digest
        .strip_prefix("sha256:")
        .ok_or_else(|| anyhow::anyhow!("invalid sha256 digest for {label}: {expected_digest}"))?
        .to_ascii_lowercase();
    let actual_hex = hex::encode(Sha256::digest(bytes));
    anyhow::ensure!(
        actual_hex == expected_hex,
        "{label} SHA-256 digest mismatch: expected {expected_hex}, got {actual_hex}"
    );
    Ok(())
}

fn is_sha256_digest(d: &str) -> bool {
    d.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn parse_www_authenticate_bearer(header: &str) -> Option<(String, Option<String>, Option<String>)> {
    let rest = header
        .trim()
        .strip_prefix("Bearer ")
        .or_else(|| header.trim().strip_prefix("bearer "))?;
    let mut realm = None;
    let mut service = None;
    let mut scope = None;
    for part in rest.split(',') {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().trim_matches('"').to_string();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "realm" => realm = Some(val),
            "service" => service = Some(val),
            "scope" => scope = Some(val),
            _ => {}
        }
    }
    Some((realm?, service, scope))
}

/// Shared Registry v2 OCI config resolver used by both Silo and generic `oci`
/// update sources. Obtains an anonymous pull bearer token, resolves the index
/// to the host-arch platform manifest, verifies SHA-256 digests on both the
/// platform manifest and config blob, and validates `os` and `architecture`.
#[allow(clippy::too_many_arguments)]
async fn resolve_oci_image_config(
    client: &reqwest::Client,
    registry_base: &str,
    repo_path: &str,
    tag: &str,
    oci_arch: &str,
    oci_variant: Option<&str>,
    direct_token_endpoint: bool,
    label_ctx: &str,
) -> anyhow::Result<serde_json::Value> {
    let base = registry_base.trim().trim_end_matches('/');
    let accept = "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";
    let reg_base = format!("{base}/v2/{repo_path}");
    let manifest_url = format!("{reg_base}/manifests/{tag}");

    let (token_opt, index_bytes) = if direct_token_endpoint {
        let token_url = format!("{base}/token?scope=repository:{repo_path}:pull");
        let (tok_status, _, tok_body) =
            fetch_bounded_upstream(client, &token_url, &[], None, MAX_OCI_JSON_BYTES).await?;
        anyhow::ensure!(
            tok_status.is_success(),
            "OCI token endpoint returned {tok_status} for {repo_path}"
        );
        let token_resp: serde_json::Value = serde_json::from_slice(&tok_body)?;
        let token = token_resp
            .get("token")
            .or_else(|| token_resp.get("access_token"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("missing pull token for {repo_path}"))?
            .to_string();

        let (idx_status, _, idx_body) = fetch_bounded_upstream(
            client,
            &manifest_url,
            &[("Accept", accept)],
            Some(&token),
            MAX_OCI_JSON_BYTES,
        )
        .await?;
        anyhow::ensure!(
            idx_status.is_success(),
            "{label_ctx} manifest request returned {idx_status} for {repo_path}:{tag}"
        );
        (Some(token), idx_body)
    } else {
        let (status, headers, body) = fetch_bounded_upstream(
            client,
            &manifest_url,
            &[("Accept", accept)],
            None,
            MAX_OCI_JSON_BYTES,
        )
        .await?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            let www_auth = headers
                .get(reqwest::header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow::anyhow!("{label_ctx} 401 without WWW-Authenticate"))?;
            let (realm, service, scope) =
                parse_www_authenticate_bearer(www_auth).ok_or_else(|| {
                    anyhow::anyhow!("{label_ctx} unsupported WWW-Authenticate header")
                })?;
            let mut token_url = ensure_safe_upstream_url(&realm)?;
            {
                let mut pairs = token_url.query_pairs_mut();
                if let Some(svc) = service {
                    pairs.append_pair("service", &svc);
                }
                let eff_scope = scope.unwrap_or_else(|| format!("repository:{repo_path}:pull"));
                pairs.append_pair("scope", &eff_scope);
            }
            let (tok_status, _, tok_body) =
                fetch_bounded_upstream(client, token_url.as_str(), &[], None, MAX_OCI_JSON_BYTES)
                    .await?;
            anyhow::ensure!(
                tok_status.is_success(),
                "OCI token endpoint returned {tok_status} for {repo_path}"
            );
            let token_resp: serde_json::Value = serde_json::from_slice(&tok_body)?;
            let token = token_resp
                .get("token")
                .or_else(|| token_resp.get("access_token"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("missing pull token for {repo_path}"))?
                .to_string();
            let (idx_status, _, idx_body) = fetch_bounded_upstream(
                client,
                &manifest_url,
                &[("Accept", accept)],
                Some(&token),
                MAX_OCI_JSON_BYTES,
            )
            .await?;
            anyhow::ensure!(
                idx_status.is_success(),
                "{label_ctx} manifest request returned {idx_status} for {repo_path}:{tag}"
            );
            (Some(token), idx_body)
        } else {
            anyhow::ensure!(
                status.is_success(),
                "{label_ctx} manifest request returned {status} for {repo_path}:{tag}"
            );
            (None, body)
        }
    };

    let index: serde_json::Value = serde_json::from_slice(&index_bytes)?;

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
                    let Some(platform) = m.get("platform") else {
                        return false;
                    };
                    let os_ok = platform.get("os").and_then(|v| v.as_str()) == Some("linux");
                    let arch_ok =
                        platform.get("architecture").and_then(|v| v.as_str()) == Some(oci_arch);
                    let variant_ok = match oci_variant {
                        Some(expected_var) => {
                            platform.get("variant").and_then(|v| v.as_str()) == Some(expected_var)
                        }
                        None => true,
                    };
                    os_ok && arch_ok && variant_ok
                })
                .and_then(|m| m.get("digest"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    let arch_desc = match oci_variant {
                        Some(v) => format!("{oci_arch}/{v}"),
                        None => oci_arch.to_string(),
                    };
                    anyhow::anyhow!("{label_ctx} {tag} image has no linux/{arch_desc} manifest")
                })?;
            anyhow::ensure!(
                is_sha256_digest(plat_digest),
                "invalid {label_ctx} manifest digest: {plat_digest}"
            );
            let (plat_status, _, plat_bytes) = fetch_bounded_upstream(
                client,
                &format!("{reg_base}/manifests/{plat_digest}"),
                &[("Accept", accept)],
                token_opt.as_deref(),
                MAX_OCI_JSON_BYTES,
            )
            .await?;
            anyhow::ensure!(
                plat_status.is_success(),
                "{label_ctx} platform manifest returned {plat_status}"
            );
            verify_sha256_bytes(&plat_bytes, plat_digest, &format!("{label_ctx} manifest"))?;
            serde_json::from_slice(&plat_bytes)?
        } else {
            index
        };

    let config_digest = manifest
        .get("config")
        .and_then(|c| c.get("digest"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing config digest in {label_ctx} manifest"))?;
    anyhow::ensure!(
        is_sha256_digest(config_digest),
        "invalid {label_ctx} config digest: {config_digest}"
    );

    let (cfg_status, _, config_bytes) = fetch_bounded_upstream(
        client,
        &format!("{reg_base}/blobs/{config_digest}"),
        &[],
        token_opt.as_deref(),
        MAX_OCI_JSON_BYTES,
    )
    .await?;
    anyhow::ensure!(
        cfg_status.is_success(),
        "{label_ctx} config blob returned {cfg_status}"
    );
    verify_sha256_bytes(
        &config_bytes,
        config_digest,
        &format!("{label_ctx} config blob"),
    )?;
    let config: serde_json::Value = serde_json::from_slice(&config_bytes)?;

    let img_os = config
        .get("os")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    anyhow::ensure!(
        img_os.eq_ignore_ascii_case("linux"),
        "unexpected {label_ctx} image OS: {}",
        if img_os.is_empty() {
            "<missing>"
        } else {
            img_os
        }
    );
    let img_arch = config
        .get("architecture")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    anyhow::ensure!(
        img_arch.eq_ignore_ascii_case(oci_arch),
        "unexpected {label_ctx} image arch: {} (expected {})",
        if img_arch.is_empty() {
            "<missing>"
        } else {
            img_arch
        },
        oci_arch
    );

    Ok(config)
}

pub async fn detect_latest_silo_oci_revision(
    client: &reqwest::Client,
    host_arch: &str,
) -> anyhow::Result<(String, String, String)> {
    let oci_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        other => {
            anyhow::bail!(
                "Silo Server official GHCR builds support linux/amd64 and linux/arm64 only (host arch: {})",
                other
            );
        }
    };
    let ghcr_base = env::var("AETHERFLOW_SILO_GHCR_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://ghcr.io".to_string());

    let config = resolve_oci_image_config(
        client,
        &ghcr_base,
        "silo-server/silo-server",
        "latest",
        oci_arch,
        None,
        true,
        "Silo Server GHCR",
    )
    .await?;

    let labels = config
        .get("config")
        .and_then(|c| c.get("Labels"))
        .and_then(|l| l.as_object());
    let revision = labels
        .and_then(|l| l.get("org.opencontainers.image.revision"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| {
            anyhow::anyhow!("Silo Server GHCR image missing valid 40-char revision label")
        })?;
    let published_at = labels
        .and_then(|l| l.get("org.opencontainers.image.created"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Utc::now().to_rfc3339());

    Ok((
        revision.clone(),
        format!(
            "https://github.com/Silo-Server/silo-server/commit/{}",
            revision
        ),
        published_at,
    ))
}

fn parse_oci_image_ref(image_ref: &str) -> anyhow::Result<(String, String, bool)> {
    let trimmed = image_ref.trim().trim_end_matches('/');
    anyhow::ensure!(!trimmed.is_empty(), "missing OCI image reference");
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http", r)
    } else {
        ("https", trimmed)
    };
    let (host, repo_path) = rest
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("OCI image reference must be <registry>/<repository>"))?;
    let repo_clean = repo_path.trim_matches('/');
    anyhow::ensure!(
        !host.is_empty()
            && !repo_clean.is_empty()
            && !repo_clean.contains("..")
            && !repo_clean.chars().any(|c| c.is_whitespace()),
        "invalid OCI image reference {:?}",
        image_ref
    );
    let registry_base = format!("{scheme}://{host}");
    ensure_safe_upstream_url(&registry_base)?;
    let direct_token = host.eq_ignore_ascii_case("ghcr.io") || scheme == "http";
    Ok((registry_base, repo_clean.to_string(), direct_token))
}

pub async fn detect_latest_oci_image_version(
    client: &reqwest::Client,
    image_ref: &str,
    oci_tag: &str,
    update_repo: &str,
    host_arch: &str,
) -> anyhow::Result<(String, String, String)> {
    let (oci_arch, oci_variant) = match host_arch {
        "x86_64" | "amd64" => ("amd64", None),
        "aarch64" | "arm64" => ("arm64", None),
        "arm" | "armhf" | "armv7" | "armv7l" => ("arm", Some("v7")),
        other => anyhow::bail!("unsupported host architecture for OCI discovery: {other}"),
    };
    let tag = oci_tag.trim();
    anyhow::ensure!(
        !tag.is_empty()
            && tag.len() <= 128
            && tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
        "invalid OCI tag {:?}",
        oci_tag
    );

    let (registry_base, repo_path, direct_token) = parse_oci_image_ref(image_ref)?;
    let config = resolve_oci_image_config(
        client,
        &registry_base,
        &repo_path,
        tag,
        oci_arch,
        oci_variant,
        direct_token,
        "OCI",
    )
    .await?;

    let labels = config
        .get("config")
        .and_then(|c| c.get("Labels"))
        .and_then(|l| l.as_object());
    let raw_version = labels
        .and_then(|l| l.get("org.opencontainers.image.version"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("OCI image missing org.opencontainers.image.version label")
        })?;
    let stripped = raw_version
        .strip_prefix('v')
        .or_else(|| raw_version.strip_prefix('V'))
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(raw_version);
    let version = validate_discovered_version(stripped)?;

    let revision = labels
        .and_then(|l| l.get("org.opencontainers.image.revision"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let release_url = if !update_repo.trim().is_empty() {
        if let Some(ref rev) = revision {
            format!("https://github.com/{}/commit/{rev}", update_repo.trim())
        } else {
            format!("https://github.com/{}", update_repo.trim())
        }
    } else if let Some(src) = labels
        .and_then(|l| l.get("org.opencontainers.image.source"))
        .and_then(|v| v.as_str())
        .filter(|s| s.trim().starts_with("https://"))
    {
        sanitize_git_remote_url_for_display(src)
    } else {
        format!("{registry_base}/{repo_path}")
    };
    let published_at = labels
        .and_then(|l| l.get("org.opencontainers.image.created"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Utc::now().to_rfc3339());

    Ok((
        version,
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&release_url),
        published_at,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::workers) struct OsReleaseInfo {
    pub distro: String,
    pub codename: String,
}

pub(in crate::workers) fn parse_os_release_file(path: &Path) -> anyhow::Result<OsReleaseInfo> {
    let raw = fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("failed to read {}: {e}", path.display()))?;
    parse_os_release_text(&raw)
}

pub(in crate::workers) fn parse_os_release_text(raw: &str) -> anyhow::Result<OsReleaseInfo> {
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
        let val = v.trim().trim_matches('"').trim_matches('\'').trim();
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
        anyhow::bail!(
            "unsupported OS for apt_remote (ID={:?}, ID_LIKE={:?}; expected debian or ubuntu)",
            id,
            id_like
        );
    };

    if !codename.is_empty() {
        anyhow::ensure!(
            codename.len() <= 64
                && codename
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !codename.contains(".."),
            "invalid VERSION_CODENAME {:?} in os-release",
            codename
        );
    }

    Ok(OsReleaseInfo { distro, codename })
}

pub(in crate::workers) fn parse_deb822_max_package_version(
    packages_text: &str,
    package_name: &str,
    deb_arch: &str,
) -> anyhow::Result<String> {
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

    for raw_line in packages_text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            flush(&mut cur_pkg, &mut cur_arch, &mut cur_ver, &mut stanzas);
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        if let Some((key, val)) = line.split_once(':') {
            let v = val.trim();
            if key.eq_ignore_ascii_case("Package") {
                cur_pkg = v.to_string();
            } else if key.eq_ignore_ascii_case("Architecture") {
                cur_arch = v.to_string();
            } else if key.eq_ignore_ascii_case("Version") {
                cur_ver = v.to_string();
            }
        }
    }
    flush(&mut cur_pkg, &mut cur_arch, &mut cur_ver, &mut stanzas);

    // Jellyfin unstable's `jellyfin` metapackage is Architecture: all, so it appears even in
    // binary-armhf/Packages where `jellyfin-server` has no armhf build. Always require a
    // host-arch `jellyfin-server` stanza matching the exact same Version so uninstallable
    // architectures fail closed.
    let require_jellyfin_server = package_name == "jellyfin";

    for (pkg, arch, ver) in &stanzas {
        if pkg != package_name {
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
        if !af_release::lifecycle::validate_exact_apt_version(ver)
            || validate_discovered_version(ver).is_err()
        {
            continue;
        }
        let replace = best
            .as_deref()
            .is_none_or(|cur| compare_debian_versions_str(ver, cur) == std::cmp::Ordering::Greater);
        if replace {
            best = Some(ver.clone());
        }
    }

    best.ok_or_else(|| {
        anyhow::anyhow!(
            "no valid deb822 stanza found for package '{}' (arch '{}')",
            package_name,
            deb_arch
        )
    })
}

fn decompress_bounded(bytes: &[u8], suffix: &str) -> anyhow::Result<String> {
    let mut out = Vec::new();
    match suffix {
        ".gz" => {
            let decoder = flate2::read::GzDecoder::new(bytes);
            decoder
                .take((MAX_APT_DECOMPRESSED_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| anyhow::anyhow!("gzip decompression failed: {e}"))?;
        }
        ".xz" => {
            let decoder = xz2::read::XzDecoder::new(bytes);
            decoder
                .take((MAX_APT_DECOMPRESSED_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| anyhow::anyhow!("xz decompression failed: {e}"))?;
        }
        "" => {
            anyhow::ensure!(
                bytes.len() <= MAX_APT_DECOMPRESSED_BYTES,
                "uncompressed Packages index exceeded {MAX_APT_DECOMPRESSED_BYTES} byte limit"
            );
            out.extend_from_slice(bytes);
        }
        other => anyhow::bail!("unsupported compression suffix {other:?}"),
    }
    anyhow::ensure!(
        out.len() <= MAX_APT_DECOMPRESSED_BYTES,
        "decompressed Packages index exceeded {MAX_APT_DECOMPRESSED_BYTES} byte limit"
    );
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub async fn detect_latest_apt_remote_version(
    client: &reqwest::Client,
    repo_url_template: &str,
    apt_suite_template: &str,
    apt_component: &str,
    package_name: &str,
    host_arch: &str,
    os_release_path: &Path,
) -> anyhow::Result<(String, String, String)> {
    let deb_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "arm" | "armhf" | "armv7" | "armv7l" => "armhf",
        other => anyhow::bail!("unsupported architecture for apt_remote: {other}"),
    };
    let pkg = package_name.trim();
    anyhow::ensure!(!pkg.is_empty(), "missing update_package for apt_remote");
    anyhow::ensure!(
        !repo_url_template.trim().is_empty(),
        "missing update_repo_url for apt_remote"
    );
    anyhow::ensure!(
        !apt_suite_template.trim().is_empty(),
        "missing apt_suite for apt_remote"
    );

    let needs_distro =
        repo_url_template.contains("{distro}") || apt_suite_template.contains("{distro}");
    let needs_codename =
        repo_url_template.contains("{codename}") || apt_suite_template.contains("{codename}");
    let os_info = if needs_distro || needs_codename {
        let info = parse_os_release_file(os_release_path)?;
        if needs_codename && info.codename.is_empty() {
            anyhow::bail!(
                "missing VERSION_CODENAME in {} for apt_remote",
                os_release_path.display()
            );
        }
        Some(info)
    } else {
        None
    };

    let expand = |tpl: &str| -> String {
        let mut s = tpl.trim().to_string();
        if let Some(ref info) = os_info {
            s = s.replace("{distro}", &info.distro);
            s = s.replace("{codename}", &info.codename);
        }
        s
    };

    let repo_url = expand(repo_url_template).trim_end_matches('/').to_string();
    ensure_safe_upstream_url(&repo_url)?;
    let suite = expand(apt_suite_template).trim_matches('/').to_string();
    let component = apt_component.trim().trim_matches('/');
    anyhow::ensure!(
        !suite.is_empty() && !suite.contains(".."),
        "invalid apt_suite {:?}",
        suite
    );
    anyhow::ensure!(
        !component.contains(".."),
        "invalid apt_component {:?}",
        component
    );

    let base_index = if component.is_empty() {
        format!("{repo_url}/{suite}/Packages")
    } else {
        format!("{repo_url}/dists/{suite}/{component}/binary-{deb_arch}/Packages")
    };

    let mut last_err = None;
    let mut fetched: Option<(String, Option<String>)> = None;
    for suffix in [".gz", ".xz", ""] {
        let index_url = format!("{base_index}{suffix}");
        match fetch_bounded_upstream(client, &index_url, &[], None, MAX_APT_COMPRESSED_BYTES).await
        {
            Ok((status, headers, body)) if status.is_success() => {
                match decompress_bounded(&body, suffix) {
                    Ok(text) => {
                        fetched = Some((text, parse_last_modified_rfc3339(&headers)));
                        break;
                    }
                    Err(e) => {
                        last_err = Some(anyhow::anyhow!("{index_url}: {e}"));
                    }
                }
            }
            Ok((status, _, _)) => {
                last_err = Some(anyhow::anyhow!("{index_url} returned HTTP {status}"));
            }
            Err(e) => {
                last_err = Some(anyhow::anyhow!("{index_url}: {e}"));
            }
        }
    }

    let (packages_text, observed_opt) = fetched.ok_or_else(|| {
        last_err.unwrap_or_else(|| anyhow::anyhow!("failed to fetch APT index from {base_index}"))
    })?;
    let version = parse_deb822_max_package_version(&packages_text, pkg, deb_arch)?;
    let release_url = sanitize_git_remote_url_for_display(&repo_url);
    let observed_at = observed_opt.unwrap_or_else(|| Utc::now().to_rfc3339());
    Ok((version, release_url, observed_at))
}

pub async fn detect_latest_npm_version(
    client: &reqwest::Client,
    package_name: &str,
    dist_tag: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_npm_version_from_registry(
        client,
        "https://registry.npmjs.org",
        package_name,
        dist_tag,
    )
    .await
}

pub(in crate::workers) async fn detect_latest_npm_version_from_registry(
    client: &reqwest::Client,
    registry_base: &str,
    package_name: &str,
    dist_tag: &str,
) -> anyhow::Result<(String, String, String)> {
    let pkg = package_name.trim();
    let tag = dist_tag.trim();
    anyhow::ensure!(
        !pkg.is_empty()
            && pkg.len() <= 214
            && !pkg.contains("..")
            && pkg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '/' | '.' | '-' | '_')),
        "invalid npm package name {:?}",
        package_name
    );
    anyhow::ensure!(
        !tag.is_empty()
            && tag != "latest"
            && tag.len() <= 64
            && tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')),
        "invalid npm dist-tag {:?}",
        dist_tag
    );

    let encoded_pkg = pkg.replace('/', "%2F");
    let base = registry_base.trim_end_matches('/');
    // Step 1: fetch the tiny dist-tags map (`/-/package/<encoded>/dist-tags`)
    // instead of the multi-megabyte full packument.
    let tags_url = format!("{base}/-/package/{encoded_pkg}/dist-tags");
    let (tags_status, _, tags_body) = fetch_bounded_upstream(
        client,
        &tags_url,
        &[("Accept", "application/json")],
        None,
        MAX_NPM_METADATA_BYTES,
    )
    .await?;
    anyhow::ensure!(
        tags_status.is_success(),
        "npm dist-tags request returned HTTP {tags_status}"
    );
    let dist_tags: serde_json::Value = serde_json::from_slice(&tags_body)
        .map_err(|e| anyhow::anyhow!("decode npm dist-tags JSON: {e}"))?;
    let raw_version = dist_tags
        .get(tag)
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("npm dist-tag {:?} not found for {}", tag, pkg))?;
    let version = validate_discovered_version(raw_version)?;

    // Step 2: fetch only the single version document (`/<encoded>/<version>`)
    // to verify `dist.integrity` and `dist.tarball`.
    let ver_url = format!("{base}/{encoded_pkg}/{version}");
    let (ver_status, ver_headers, ver_body) = fetch_bounded_upstream(
        client,
        &ver_url,
        &[("Accept", "application/json")],
        None,
        MAX_NPM_METADATA_BYTES,
    )
    .await?;
    anyhow::ensure!(
        ver_status.is_success(),
        "npm version document request returned HTTP {ver_status}"
    );
    let ver_doc: serde_json::Value = serde_json::from_slice(&ver_body)
        .map_err(|e| anyhow::anyhow!("decode npm version JSON: {e}"))?;
    if let Some(doc_ver) = ver_doc.get("version").and_then(|v| v.as_str()) {
        anyhow::ensure!(
            doc_ver.trim() == version,
            "npm version document mismatch: expected {version}, got {doc_ver}"
        );
    }
    let dist = ver_doc
        .get("dist")
        .ok_or_else(|| anyhow::anyhow!("npm registry missing dist metadata for {pkg}@{version}"))?;
    let integrity = dist
        .get("integrity")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && !s.chars().any(|c| c.is_whitespace())
                && (s.starts_with("sha512-") || s.starts_with("sha256-"))
        })
        .ok_or_else(|| anyhow::anyhow!("npm version {version} missing valid dist.integrity"))?;
    let _ = integrity;
    let tarball = dist
        .get("tarball")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("npm version {version} missing dist.tarball"))?;
    ensure_safe_upstream_url(tarball)?;

    let observed_at =
        parse_last_modified_rfc3339(&ver_headers).unwrap_or_else(|| Utc::now().to_rfc3339());
    let release_url = format!("https://www.npmjs.com/package/{pkg}/v/{version}");
    Ok((version, release_url, observed_at))
}

pub async fn detect_latest_grafana_nightly_version(
    client: &reqwest::Client,
    versions_url: &str,
    host_arch: &str,
) -> anyhow::Result<(String, String, String)> {
    let gf_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "arm" | "armhf" | "armv7" | "armv7l" => "armv7",
        other => anyhow::bail!("unsupported architecture for Grafana nightly: {other}"),
    };
    let base_url = if versions_url.trim().is_empty() {
        "https://grafana.com/api/grafana/versions"
    } else {
        versions_url.trim().trim_end_matches('/')
    };

    let (status, _, body) = fetch_bounded_upstream(
        client,
        base_url,
        &[("Accept", "application/json")],
        None,
        MAX_GRAFANA_JSON_BYTES,
    )
    .await?;
    anyhow::ensure!(
        status.is_success(),
        "Grafana versions API returned HTTP {status}"
    );

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| anyhow::anyhow!("decode Grafana versions JSON: {e}"))?;
    let items = payload
        .get("items")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("Grafana versions response missing items array"))?;

    let mut candidates: Vec<(String, String)> = Vec::new();
    for item in items {
        let is_nightly = item
            .get("channels")
            .and_then(|c| c.get("nightly"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !is_nightly {
            continue;
        }
        let Some(raw_ver) = item.get("version").and_then(|v| v.as_str()) else {
            continue;
        };
        let Ok(ver) = validate_discovered_version(raw_ver) else {
            continue;
        };
        if !af_release::lifecycle::validate_exact_apt_version(&ver) {
            continue;
        }
        let release_date = item
            .get("releaseDate")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if !candidates.iter().any(|(v, _)| v == &ver) {
            candidates.push((ver, release_date));
        }
    }
    anyhow::ensure!(!candidates.is_empty(), "no Grafana nightly versions found");
    candidates.sort_by(|(a, _), (b, _)| compare_debian_versions_str(b, a));

    let mut last_err: Option<anyhow::Error> = None;
    for (version, release_date) in candidates.into_iter().take(5) {
        let pkgs_url = format!("{base_url}/{version}/packages");
        let (pkg_status, _, pkg_body) = match fetch_bounded_upstream(
            client,
            &pkgs_url,
            &[("Accept", "application/json")],
            None,
            MAX_GRAFANA_JSON_BYTES,
        )
        .await
        {
            Ok(resp) => resp,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        if !pkg_status.is_success() {
            last_err = Some(anyhow::anyhow!(
                "Grafana packages API for {version} returned HTTP {pkg_status}"
            ));
            continue;
        }
        let pkgs_payload: serde_json::Value = match serde_json::from_slice(&pkg_body) {
            Ok(v) => v,
            Err(e) => {
                last_err = Some(anyhow::anyhow!("decode Grafana packages JSON: {e}"));
                continue;
            }
        };
        let Some(pkg_items) = pkgs_payload.get("items").and_then(|v| v.as_array()) else {
            last_err = Some(anyhow::anyhow!(
                "Grafana packages response missing items array for {version}"
            ));
            continue;
        };

        let has_verified_deb = pkg_items.iter().any(|p| {
            let os_ok = p.get("os").and_then(|v| v.as_str()) == Some("deb");
            let arch_ok = p.get("arch").and_then(|v| v.as_str()) == Some(gf_arch);
            let sha_ok = p
                .get("sha256")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
            let url_ok = p
                .get("url")
                .and_then(|v| v.as_str())
                .is_some_and(|u| ensure_safe_upstream_url(u).is_ok());
            os_ok && arch_ok && sha_ok && url_ok
        });
        if has_verified_deb {
            let observed_at = if release_date.is_empty() {
                Utc::now().to_rfc3339()
            } else {
                release_date
            };
            return Ok((
                version,
                "https://grafana.com/grafana/download?version=nightly".to_string(),
                observed_at,
            ));
        }
        last_err = Some(anyhow::anyhow!(
            "Grafana nightly {version} has no verified .deb package with sha256 for arch '{gf_arch}'"
        ));
    }

    Err(last_err.unwrap_or_else(|| {
        anyhow::anyhow!("no Grafana nightly version had a verified .deb for arch '{gf_arch}'")
    }))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_der_sha40_after_oid(cert_der: &[u8], oid: &[u8]) -> Option<String> {
    let pos = find_bytes(cert_der, oid)?;
    let mut rest = &cert_der[pos + oid.len()..];
    // Optional ASN.1 BOOLEAN critical flag (0x01 0x01 0xff)
    if rest.len() >= 3 && rest[0] == 0x01 && rest[1] == 0x01 {
        rest = &rest[3..];
    }
    // Fulcio v2: OCTET STRING (0x04, len 42) wrapping UTF8String (0x0c, len 40)
    // Fulcio v1: OCTET STRING (0x04, len 40)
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
}

fn extract_isolated_sha40_from_bytes(bytes: &[u8]) -> Option<String> {
    for tag in [0x0cu8, 0x04u8] {
        for i in 0..bytes.len().saturating_sub(42) {
            if bytes[i] == tag && bytes[i + 1] == 0x28 {
                let cand = &bytes[i + 2..i + 42];
                if cand.iter().all(|b| b.is_ascii_hexdigit()) {
                    if let Ok(s) = std::str::from_utf8(cand) {
                        return Some(s.to_ascii_lowercase());
                    }
                }
            }
        }
    }
    let is_lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let mut i = 0usize;
    while i < bytes.len() {
        if is_lower_hex(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_lower_hex(bytes[i]) {
                i += 1;
            }
            if i - start == 40 {
                if let Ok(s) = std::str::from_utf8(&bytes[start..i]) {
                    return Some(s.to_string());
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

pub(in crate::workers) fn extract_gitea_nightly_commit_from_sigstore(
    bundle_bytes: &[u8],
) -> anyhow::Result<String> {
    const EXPECTED_IDENTITY: &[u8] =
        b"go-gitea/gitea/.github/workflows/release-nightly.yml@refs/heads/main";
    // Fulcio OID 1.3.6.1.4.1.57264.1.13 (Source Repository Digest),
    // .1.19 (Source Repository Digest v2), .1.10 (Build Signer Digest), and .1.3 (GitHub Workflow SHA)
    const FULCIO_OID_SOURCE_DIGEST: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x0d,
    ];
    const FULCIO_OID_SOURCE_DIGEST_V2: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x13,
    ];
    const FULCIO_OID_BUILD_SIGNER_DIGEST: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x0a,
    ];
    const FULCIO_OID_WORKFLOW_SHA: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x03,
    ];

    let bundle: serde_json::Value = serde_json::from_slice(bundle_bytes)
        .map_err(|e| anyhow::anyhow!("decode Gitea sigstore bundle JSON: {e}"))?;
    let cert_b64 = bundle
        .get("verificationMaterial")
        .and_then(|v| v.get("certificate"))
        .and_then(|c| c.get("rawBytes"))
        .and_then(|r| r.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Gitea sigstore bundle missing verificationMaterial.certificate.rawBytes"
            )
        })?;
    let cert_der = base64::engine::general_purpose::STANDARD
        .decode(cert_b64)
        .map_err(|e| anyhow::anyhow!("base64 decode Gitea Fulcio certificate: {e}"))?;

    anyhow::ensure!(
        find_bytes(&cert_der, EXPECTED_IDENTITY).is_some(),
        "Gitea sigstore certificate missing required release-nightly workflow identity"
    );

    let msg_digest = bundle
        .get("messageSignature")
        .and_then(|m| m.get("messageDigest"))
        .ok_or_else(|| {
            anyhow::anyhow!("Gitea sigstore bundle missing messageSignature.messageDigest")
        })?;
    if let Some(alg) = msg_digest.get("algorithm").and_then(|v| v.as_str()) {
        anyhow::ensure!(
            alg == "SHA2_256",
            "Gitea sigstore messageDigest has unsupported algorithm {:?}",
            alg
        );
    }
    let digest_b64 = msg_digest
        .get("digest")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("Gitea sigstore bundle missing messageSignature.messageDigest.digest")
        })?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(digest_b64)
        .map_err(|e| anyhow::anyhow!("base64 decode Gitea messageDigest: {e}"))?;
    anyhow::ensure!(
        decoded.len() == 32,
        "Gitea sigstore messageDigest must be 32 bytes (got {})",
        decoded.len()
    );

    let commit = [
        FULCIO_OID_SOURCE_DIGEST,
        FULCIO_OID_SOURCE_DIGEST_V2,
        FULCIO_OID_BUILD_SIGNER_DIGEST,
        FULCIO_OID_WORKFLOW_SHA,
    ]
    .into_iter()
    .find_map(|oid| extract_der_sha40_after_oid(&cert_der, oid))
    .or_else(|| extract_isolated_sha40_from_bytes(&cert_der))
    .ok_or_else(|| anyhow::anyhow!("Gitea sigstore certificate missing 40-hex commit SHA"))?;

    validate_discovered_version(&commit)
}

pub async fn detect_latest_gitea_nightly_revision(
    client: &reqwest::Client,
    repo_url: &str,
    update_repo: &str,
    host_arch: &str,
) -> anyhow::Result<(String, String, String)> {
    let gitea_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "arm" | "armhf" | "armv7" | "armv7l" => "arm-6",
        other => anyhow::bail!("unsupported architecture for Gitea nightly: {other}"),
    };
    let base_url = if repo_url.trim().is_empty() {
        "https://dl.gitea.com/gitea/main-nightly"
    } else {
        repo_url.trim().trim_end_matches('/')
    };
    let sigstore_url = format!("{base_url}/gitea-main-nightly-linux-{gitea_arch}.sigstore.json");
    let (status, headers, body) =
        fetch_bounded_upstream(client, &sigstore_url, &[], None, MAX_SIGSTORE_BUNDLE_BYTES).await?;
    anyhow::ensure!(
        status.is_success(),
        "Gitea sigstore bundle request returned HTTP {status} ({sigstore_url})"
    );
    let commit = extract_gitea_nightly_commit_from_sigstore(&body)?;
    let gh_repo = if update_repo.trim().is_empty() {
        "go-gitea/gitea"
    } else {
        update_repo.trim()
    };
    let release_url = format!("https://github.com/{gh_repo}/commit/{commit}");
    let observed_at =
        parse_last_modified_rfc3339(&headers).unwrap_or_else(|| Utc::now().to_rfc3339());
    Ok((commit, release_url, observed_at))
}

pub(in crate::workers) fn parse_kasmvnc_preview_index_for_arch(
    html: &str,
    deb_arch: &str,
) -> anyhow::Result<(String, String, String, String)> {
    static KASMVNC_HREF_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r#"href\s*=\s*["']?(/kasmvnc/([0-9a-f]{40})/(kasmvncserver_portable_([0-9]+\.[0-9]+\.[0-9]+)_master_([0-9a-f]{6})_adapters_(amd64|arm64)\.deb))["']?(?:[\s>]|$)"#,
        )
        .unwrap()
    });

    let mut matches: Vec<(String, String, String, String)> = Vec::new();
    for caps in KASMVNC_HREF_RE.captures_iter(html) {
        let deb_path = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let sha40 = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let deb_name = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        let ver = caps.get(4).map(|m| m.as_str()).unwrap_or("");
        let sha6 = caps.get(5).map(|m| m.as_str()).unwrap_or("");
        let arch = caps.get(6).map(|m| m.as_str()).unwrap_or("");
        if arch != deb_arch || sha6 != &sha40[..6] {
            continue;
        }
        let tuple = (
            ver.to_string(),
            sha40.to_string(),
            deb_path.to_string(),
            deb_name.to_string(),
        );
        if !matches.contains(&tuple) {
            matches.push(tuple);
        }
    }
    anyhow::ensure!(
        matches.len() == 1,
        "expected exactly 1 KasmVNC preview build for arch '{}', found {}",
        deb_arch,
        matches.len()
    );
    Ok(matches.remove(0))
}

pub(in crate::workers) fn verify_kasmvnc_sha256_manifest(
    sha256_text: &str,
    expected_filename: &str,
) -> anyhow::Result<String> {
    for line in sha256_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(file_tok) = parts.next() else {
            continue;
        };
        let clean_name = file_tok.trim_start_matches('*').trim_start_matches("./");
        if clean_name == expected_filename
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(hash.to_ascii_lowercase());
        }
    }
    anyhow::bail!(
        "KasmVNC .sha256 manifest missing valid 64-hex digest for '{}'",
        expected_filename
    );
}

pub async fn detect_latest_kasmvnc_preview_version(
    client: &reqwest::Client,
    index_url: &str,
    update_repo: &str,
    host_arch: &str,
) -> anyhow::Result<(String, String, String)> {
    detect_latest_kasmvnc_preview_version_with_os_release(
        client,
        index_url,
        update_repo,
        host_arch,
        Path::new("/etc/os-release"),
    )
    .await
}

pub(in crate::workers) async fn detect_latest_kasmvnc_preview_version_with_os_release(
    client: &reqwest::Client,
    index_url: &str,
    update_repo: &str,
    host_arch: &str,
    os_release_path: &Path,
) -> anyhow::Result<(String, String, String)> {
    let deb_arch = match host_arch {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        other => anyhow::bail!(
            "KasmVNC master preview builds support linux/amd64 and linux/arm64 only (host arch: {other})"
        ),
    };
    if let Ok(os_info) = parse_os_release_file(os_release_path) {
        if (os_info.distro == "debian" && os_info.codename == "bullseye")
            || (os_info.distro == "ubuntu" && os_info.codename == "focal")
        {
            anyhow::bail!(
                "KasmVNC master preview builds require OpenSSL 3 and are unsupported on {} {}",
                os_info.distro,
                os_info.codename
            );
        }
    }
    let eff_index_url = if index_url.trim().is_empty() {
        "https://kasmweb-build-artifacts.s3.amazonaws.com/kasmvnc/preview-builds/index.html"
    } else {
        index_url.trim()
    };
    let parsed_index = ensure_safe_upstream_url(eff_index_url)?;
    let origin = {
        let scheme = parsed_index.scheme();
        let host = parsed_index.host_str().unwrap_or("");
        match parsed_index.port() {
            Some(p) => format!("{scheme}://{host}:{p}"),
            None => format!("{scheme}://{host}"),
        }
    };

    let (status, headers, body) =
        fetch_bounded_upstream(client, eff_index_url, &[], None, MAX_KASMVNC_HTML_BYTES).await?;
    anyhow::ensure!(
        status.is_success(),
        "KasmVNC preview index returned HTTP {status}"
    );
    let html = String::from_utf8_lossy(&body);
    let (ver, sha40, deb_path, deb_name) = parse_kasmvnc_preview_index_for_arch(&html, deb_arch)?;

    let sha_path = deb_path
        .strip_suffix(".deb")
        .ok_or_else(|| anyhow::anyhow!("unexpected KasmVNC path {deb_path}"))?;
    let sha_url = format!("{origin}{sha_path}.sha256");
    let (sha_status, sha_headers, sha_body) =
        fetch_bounded_upstream(client, &sha_url, &[], None, MAX_KASMVNC_SHA256_BYTES).await?;
    anyhow::ensure!(
        sha_status.is_success(),
        "KasmVNC preview .sha256 manifest returned HTTP {sha_status} ({sha_url})"
    );
    let sha_text = String::from_utf8_lossy(&sha_body);
    let _digest = verify_kasmvnc_sha256_manifest(&sha_text, &deb_name)?;

    let version = validate_discovered_version(&format!("{ver}-{sha40}"))?;
    let gh_repo = if update_repo.trim().is_empty() {
        "kasmtech/KasmVNC"
    } else {
        update_repo.trim()
    };
    let release_url = format!("https://github.com/{gh_repo}/commit/{sha40}");
    let observed_at = parse_last_modified_rfc3339(&sha_headers)
        .or_else(|| parse_last_modified_rfc3339(&headers))
        .unwrap_or_else(|| Utc::now().to_rfc3339());
    Ok((version, release_url, observed_at))
}

#[cfg(test)]
mod silo_oci_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    static SILO_ENV_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    struct RestoreSiloGhcrBase(Option<String>);
    impl Drop for RestoreSiloGhcrBase {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => env::set_var("AETHERFLOW_SILO_GHCR_BASE", v),
                None => env::remove_var("AETHERFLOW_SILO_GHCR_BASE"),
            }
        }
    }

    async fn spawn_mock_ghcr<F>(
        expected_reqs: usize,
        handler: F,
    ) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            for _ in 0..expected_reqs {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                let body = handler(path);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{}", addr), handle)
    }

    async fn probe_with_mock<F>(
        expected_reqs: usize,
        host_arch: &str,
        handler: F,
    ) -> anyhow::Result<(String, String, String)>
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        let _guard = SILO_ENV_MUTEX.lock().await;
        let _restore = RestoreSiloGhcrBase(env::var("AETHERFLOW_SILO_GHCR_BASE").ok());
        let (base_url, server) = spawn_mock_ghcr(expected_reqs, handler).await;
        env::set_var("AETHERFLOW_SILO_GHCR_BASE", base_url);
        let client = reqwest::Client::new();
        let res = detect_latest_silo_oci_revision(&client, host_arch).await;
        server.await.unwrap();
        res
    }

    fn sha256_digest(body: &str) -> String {
        use sha2::{Digest, Sha256};
        format!("sha256:{}", hex::encode(Sha256::digest(body.as_bytes())))
    }

    #[tokio::test]
    async fn detect_latest_silo_oci_revision_reads_platform_config_label_and_rejects_bad_arch() {
        let client = reqwest::Client::new();
        let bad_arch = detect_latest_silo_oci_revision(&client, "riscv64")
            .await
            .expect_err("expected unsupported arch to fail");
        assert!(bad_arch.to_string().contains("linux/amd64 and linux/arm64"));

        let rev = "b21744ba97aabd33569629c2f18dacc4ea77b134";
        let cfg_body = format!(
            r#"{{"os":"linux","architecture":"amd64","config":{{"Labels":{{"org.opencontainers.image.revision":"{rev}","org.opencontainers.image.created":"2026-12-06T02:50:01Z"}}}}}}"#
        );
        let cfg_digest = sha256_digest(&cfg_body);
        let plat_body = format!(r#"{{"config":{{"digest":"{cfg_digest}"}},"layers":[]}}"#);
        let plat_digest = sha256_digest(&plat_body);
        let plat_owned = plat_digest.clone();
        let plat_body_owned = plat_body.clone();
        let cfg_body_owned = cfg_body.clone();

        let res = probe_with_mock(4, "x86_64", move |path| {
            if path.starts_with("/token") {
                r#"{"token":"test-token"}"#.to_string()
            } else if path.ends_with("/manifests/latest") {
                format!(
                    r#"{{"manifests":[{{"digest":"{plat_owned}","platform":{{"os":"linux","architecture":"amd64"}}}}]}}"#
                )
            } else if path.ends_with(&format!("/manifests/{plat_owned}")) {
                plat_body_owned.clone()
            } else {
                cfg_body_owned.clone()
            }
        })
        .await;

        let (got_rev, got_url, got_ts) = res.expect("silo oci probe should succeed");
        assert_eq!(got_rev, rev);
        assert_eq!(
            got_url,
            format!("https://github.com/Silo-Server/silo-server/commit/{rev}")
        );
        assert_eq!(got_ts, "2026-12-06T02:50:01Z");
    }

    #[tokio::test]
    async fn detect_latest_silo_oci_revision_rejects_mismatched_or_missing_os_arch_and_bad_digest()
    {
        let rev = "b21744ba97aabd33569629c2f18dacc4ea77b134";

        let bad_os_body = format!(
            r#"{{"os":"windows","architecture":"amd64","config":{{"Labels":{{"org.opencontainers.image.revision":"{rev}"}}}}}}"#
        );
        let bad_os_digest = sha256_digest(&bad_os_body);
        let bad_os = probe_with_mock(3, "x86_64", move |path| {
            if path.starts_with("/token") {
                r#"{"token":"test-token"}"#.to_string()
            } else if path.ends_with("/manifests/latest") {
                format!(r#"{{"config":{{"digest":"{bad_os_digest}"}},"layers":[]}}"#)
            } else {
                bad_os_body.clone()
            }
        })
        .await
        .expect_err("expected non-linux OS to fail");
        assert!(
            bad_os
                .to_string()
                .contains("unexpected Silo Server GHCR image OS"),
            "unexpected error: {bad_os}"
        );

        let missing_os_body = format!(
            r#"{{"architecture":"amd64","config":{{"Labels":{{"org.opencontainers.image.revision":"{rev}"}}}}}}"#
        );
        let missing_os_digest = sha256_digest(&missing_os_body);
        let missing_os = probe_with_mock(3, "x86_64", move |path| {
            if path.starts_with("/token") {
                r#"{"token":"test-token"}"#.to_string()
            } else if path.ends_with("/manifests/latest") {
                format!(r#"{{"config":{{"digest":"{missing_os_digest}"}},"layers":[]}}"#)
            } else {
                missing_os_body.clone()
            }
        })
        .await
        .expect_err("expected missing OS to fail closed");
        assert!(
            missing_os
                .to_string()
                .contains("unexpected Silo Server GHCR image OS"),
            "unexpected error: {missing_os}"
        );

        let bad_arch_body = format!(
            r#"{{"os":"linux","architecture":"arm64","config":{{"Labels":{{"org.opencontainers.image.revision":"{rev}"}}}}}}"#
        );
        let bad_arch_digest = sha256_digest(&bad_arch_body);
        let bad_arch = probe_with_mock(3, "x86_64", move |path| {
            if path.starts_with("/token") {
                r#"{"token":"test-token"}"#.to_string()
            } else if path.ends_with("/manifests/latest") {
                format!(r#"{{"config":{{"digest":"{bad_arch_digest}"}},"layers":[]}}"#)
            } else {
                bad_arch_body.clone()
            }
        })
        .await
        .expect_err("expected mismatched arch to fail");
        assert!(
            bad_arch
                .to_string()
                .contains("unexpected Silo Server GHCR image arch"),
            "unexpected error: {bad_arch}"
        );

        let bad_digest = format!("sha256:{}", "0".repeat(64));
        let tampered = probe_with_mock(3, "x86_64", move |path| {
            if path.starts_with("/token") {
                r#"{"token":"test-token"}"#.to_string()
            } else if path.ends_with("/manifests/latest") {
                format!(r#"{{"config":{{"digest":"{bad_digest}"}},"layers":[]}}"#)
            } else {
                format!(
                    r#"{{"os":"linux","architecture":"amd64","config":{{"Labels":{{"org.opencontainers.image.revision":"{rev}"}}}}}}"#
                )
            }
        })
        .await
        .expect_err("expected tampered config digest to fail");
        assert!(
            tampered.to_string().contains("SHA-256 digest mismatch"),
            "unexpected error: {tampered}"
        );
    }

    #[tokio::test]
    async fn detect_latest_silo_oci_revision_rejects_missing_or_malformed_revision_label() {
        for bad_labels in [
            r#"{}"#.to_string(),
            r#"{"org.opencontainers.image.revision":"abc123"}"#.to_string(),
            format!(
                r#"{{"org.opencontainers.image.revision":"{}z"}}"#,
                "a".repeat(39)
            ),
        ] {
            let cfg_body = format!(
                r#"{{"os":"linux","architecture":"amd64","config":{{"Labels":{bad_labels}}}}}"#
            );
            let cfg_digest = sha256_digest(&cfg_body);
            let err = probe_with_mock(3, "x86_64", move |path| {
                if path.starts_with("/token") {
                    r#"{"token":"test-token"}"#.to_string()
                } else if path.ends_with("/manifests/latest") {
                    format!(r#"{{"config":{{"digest":"{cfg_digest}"}},"layers":[]}}"#)
                } else {
                    cfg_body.clone()
                }
            })
            .await
            .expect_err("expected missing/malformed revision label to fail");
            assert!(
                err.to_string()
                    .contains("missing valid 40-char revision label"),
                "unexpected error for {bad_labels}: {err}"
            );
        }
    }

    #[tokio::test]
    #[ignore = "live network probe across all 34 nightly channel apps; run explicitly with --ignored --nocapture"]
    async fn live_probe_all_34_nightly_apps() {
        let catalog: std::collections::BTreeMap<String, af_models::PackageAutomation> =
            serde_json::from_str(crate::EMBEDDED_AUTOMATION_JSON)
                .expect("EMBEDDED_AUTOMATION_JSON must parse");
        let nightly_apps: Vec<(String, af_models::PackageAutomation)> = catalog
            .into_iter()
            .filter(|(_, a)| a.channels.contains_key(af_models::UPDATE_CHANNEL_NIGHTLY))
            .collect();
        assert_eq!(
            nightly_apps.len(),
            34,
            "expected 34 apps with channels.nightly"
        );

        let client = build_github_http_client();
        let mut failures: Vec<(String, String)> = Vec::new();
        println!("| App | Source | Scheme | Version | Release URL | Error |");
        println!("|---|---|---|---|---|---|");

        for (name, automation) in nightly_apps {
            let mut pkg = Package {
                name: name.clone(),
                selected_channel: af_models::UPDATE_CHANNEL_NIGHTLY.to_string(),
                ..Default::default()
            };
            af_models::merge_package_automation(&mut pkg, &automation);
            let discovery = af_models::package_for_discovery(&pkg);
            let scheme = discovery
                .active_channel_spec
                .as_ref()
                .map(|s| s.version_scheme.as_str())
                .unwrap_or("");
            match detect_latest_version(&client, "https://api.github.com", &discovery).await {
                Ok((ver, url, _obs)) => {
                    println!(
                        "| {} | {} | {} | `{}` | {} | — |",
                        name, discovery.update_source, scheme, ver, url
                    );
                }
                Err(err) => {
                    let msg = err.to_string().replace('\n', " ");
                    println!(
                        "| {} | {} | {} | — | — | {} |",
                        name, discovery.update_source, scheme, msg
                    );
                    failures.push((name, msg));
                }
            }
        }

        assert!(
            failures.is_empty(),
            "live nightly discovery failed for {} app(s): {:#?}",
            failures.len(),
            failures
        );
    }
}

#[cfg(test)]
mod channel_discovery_fixture_tests {
    use super::*;
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::get,
        Router,
    };
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write as _;

    async fn start_mock_http(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (format!("http://{addr}"), handle)
    }

    fn sha256_prefixed(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
    }

    #[tokio::test]
    async fn github_nightly_supports_patterns_named_version_pep440_and_host_arch_digests() {
        let valid_sha = format!("sha256:{}", "a".repeat(64));
        let valid_sha_for_nzb = valid_sha.clone();
        let valid_sha_for_sab = valid_sha.clone();
        let valid_sha_for_mc = valid_sha.clone();

        let router = Router::new()
            .route(
                "/repos/nzbgetcom/nzbget/releases",
                get(move || {
                    let digest = valid_sha_for_nzb.clone();
                    async move {
                        serde_json::json!([
                            {
                                "tag_name": "testing",
                                "draft": false,
                                "prerelease": true,
                                "html_url": "https://github.com/nzbgetcom/nzbget/releases/tag/testing",
                                "assets": [
                                    {
                                        "name": "nzbget-27.0.0-testing-20261217-bin-linux.run",
                                        "browser_download_url": "https://github.com/nzbgetcom/nzbget/releases/download/testing/nzbget-27.0.0-testing-20261217-bin-linux.run",
                                        "digest": null
                                    },
                                    {
                                        "name": "nzbget-27.0.0-testing-20261216-bin-linux.run",
                                        "browser_download_url": "https://github.com/nzbgetcom/nzbget/releases/download/testing/nzbget-27.0.0-testing-20261216-bin-linux.run",
                                        "digest": digest
                                    }
                                ]
                            },
                            {
                                "tag_name": "v26.3",
                                "draft": false,
                                "prerelease": false,
                                "html_url": "https://github.com/nzbgetcom/nzbget/releases/tag/v26.3",
                                "assets": [
                                    {
                                        "name": "nzbget-26.3-bin-linux.run",
                                        "browser_download_url": "https://github.com/nzbgetcom/nzbget/releases/download/v26.3/nzbget-26.3-bin-linux.run",
                                        "digest": digest
                                    }
                                ]
                            }
                        ])
                        .to_string()
                    }
                }),
            )
            .route(
                "/repos/sabnzbd/sabnzbd/releases",
                get(move || {
                    let digest = valid_sha_for_sab.clone();
                    async move {
                        serde_json::json!([
                            {
                                "tag_name": "5.2.0RC4",
                                "draft": false,
                                "prerelease": true,
                                "assets": [{"name": "SABnzbd-5.2.0RC4-src.tar.gz", "digest": digest}]
                            },
                            {
                                "tag_name": "5.2.0Beta2",
                                "draft": false,
                                "prerelease": true,
                                "assets": [{"name": "SABnzbd-5.2.0Beta2-src.tar.gz", "digest": digest}]
                            },
                            {
                                "tag_name": "5.1.0",
                                "draft": false,
                                "prerelease": false,
                                "assets": [{"name": "SABnzbd-5.1.0-src.tar.gz", "digest": digest}]
                            }
                        ])
                        .to_string()
                    }
                }),
            )
            .route(
                "/repos/McEveritts/McHub/releases",
                get(move || {
                    let digest = valid_sha_for_mc.clone();
                    async move {
                        serde_json::json!([
                            {
                                "tag_name": "v0.2.4-nightly.1.1",
                                "draft": false,
                                "prerelease": true,
                                "assets": [{"name": "mchub-v0.2.4-nightly.1.1-linux-x86_64.tar.gz", "digest": null}]
                            },
                            {
                                "tag_name": "v0.2.3-nightly.26.1",
                                "draft": false,
                                "prerelease": true,
                                "assets": [{"name": "mchub-v0.2.3-nightly.26.1-linux-x86_64.tar.gz", "digest": digest}]
                            }
                        ])
                        .to_string()
                    }
                }),
            )
            .route(
                "/repos/home-assistant/core/releases",
                get(|| async {
                    serde_json::json!([
                        {"tag_name": "2026.12.0b7", "draft": false, "prerelease": true, "assets": []},
                        {"tag_name": "2026.11.3", "draft": false, "prerelease": false, "assets": []}
                    ])
                    .to_string()
                }),
            );

        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        // 1. nzbget: asset_pattern (?P<version>...) skips digest-less 20261217 and picks 20261216
        let (nzb_ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            "nzbgetcom/nzbget",
            "nightly",
            r"^(v[0-9]+\.[0-9]+(\.[0-9]+)?|testing)$",
            r"^nzbget-(?P<version>[0-9]+\.[0-9]+(?:\.[0-9]+)?(?:-testing-[0-9]{8})?)-bin-linux\.run$",
            "semver",
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(nzb_ver, "27.0.0-testing-20261216");

        // 2. sabnzbd: PEP 440 ordering picks 5.2.0RC4 > 5.2.0Beta2 > 5.1.0 with verified digest
        let (sab_ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            "sabnzbd/sabnzbd",
            "nightly",
            r"^[0-9]+\.[0-9]+\.[0-9]+((Alpha|Beta|RC)[0-9]+)?$",
            "",
            "pep440",
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(sab_ver, "5.2.0RC4");

        // 3. mchub: skips v0.2.4-nightly.1.1 (no digest), picks v0.2.3-nightly.26.1 on x86_64,
        // and rejects armhf where no host-arch asset exists.
        let (mc_ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            "McEveritts/McHub",
            "nightly",
            "",
            "",
            "semver",
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(mc_ver, "0.2.3-nightly.26.1");

        assert!(detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            "McEveritts/McHub",
            "nightly",
            "",
            "",
            "semver",
            "armhf",
        )
        .await
        .is_err());

        // 4. home-assistant/core: 0-asset PyPI repo is exempt from GitHub asset checks
        let (ha_ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            "home-assistant/core",
            "nightly",
            r"^[0-9]{4}\.[0-9]{1,2}\.[0-9]+(b[0-9]+)?$",
            "",
            "pep440",
            "armhf",
        )
        .await
        .unwrap();
        assert_eq!(ha_ver, "2026.12.0b7");

        server.abort();
    }

    #[tokio::test]
    async fn git_branch_head_and_git_tags_nightly_work_against_local_repo() {
        let dir = env::temp_dir().join(format!("af-git-chan-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("git must be installed");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        run_git(&["init", "-b", "main"]);
        fs::write(dir.join("a.txt"), "main1\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "main"]);
        let main_sha = run_git(&["rev-parse", "HEAD"]);
        run_git(&["tag", "2.5.13"]);

        run_git(&["checkout", "-b", "develop"]);
        fs::write(dir.join("a.txt"), "dev1\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "dev"]);
        let dev_sha = run_git(&["rev-parse", "HEAD"]);
        run_git(&["tag", "3.0.0-beta.4"]);
        run_git(&["checkout", "main"]);

        let repo_url = dir.to_string_lossy().to_string();
        let (head_main, _, _) = detect_latest_git_head_for_branch(&repo_url, "owner/app", "main")
            .await
            .unwrap();
        let (head_dev, url_dev, _) =
            detect_latest_git_head_for_branch(&repo_url, "owner/app", "develop")
                .await
                .unwrap();
        assert_eq!(head_main, main_sha);
        assert_eq!(head_dev, dev_sha);
        assert_ne!(head_main, head_dev);
        assert_eq!(url_dev, "https://github.com/owner/app/commits/develop");

        let (tag_stable, _, _) =
            detect_latest_git_tag_for_spec(&repo_url, "owner/app", "stable", "")
                .await
                .unwrap();
        assert_eq!(tag_stable, "2.5.13");
        let (tag_nightly, _, _) = detect_latest_git_tag_for_spec(
            &repo_url,
            "owner/app",
            "nightly",
            r"^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$",
        )
        .await
        .unwrap();
        assert_eq!(tag_nightly, "3.0.0-beta.4");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn apt_remote_supports_gz_xz_id_like_and_rejects_jellyfin_armhf() {
        let jf_amd64_plain = concat!(
            "Package: jellyfin\nArchitecture: all\nVersion: 2026121421+deb12\n\n",
            "Package: jellyfin-server\nArchitecture: amd64\nVersion: 2026121421+deb12\n\n",
        );
        let mut jf_amd64_gz = Vec::new();
        {
            let mut enc = GzEncoder::new(&mut jf_amd64_gz, Compression::default());
            enc.write_all(jf_amd64_plain.as_bytes()).unwrap();
            enc.finish().unwrap();
        }
        // armhf index has `jellyfin` (Architecture: all) but NO `jellyfin-server`
        let jf_armhf_plain = "Package: jellyfin\nArchitecture: all\nVersion: 2026121421+deb12\n\n";
        let mut jf_armhf_gz = Vec::new();
        {
            let mut enc = GzEncoder::new(&mut jf_armhf_gz, Compression::default());
            enc.write_all(jf_armhf_plain.as_bytes()).unwrap();
            enc.finish().unwrap();
        }

        // Netdata flat suite with .xz only
        let netdata_plain =
            "Package: netdata\nArchitecture: amd64\nVersion: 2.13.0.573.nightly\n\n";
        let mut netdata_xz = Vec::new();
        {
            let mut enc = xz2::write::XzEncoder::new(&mut netdata_xz, 1);
            enc.write_all(netdata_plain.as_bytes()).unwrap();
            enc.finish().unwrap();
        }

        // Notifiarr + Tailscale stanzas
        let notifiarr_plain = "Package: notifiarr\nArchitecture: amd64\nVersion: 0.10.2~3770\n\n";
        let tailscale_plain = "Package: tailscale\nArchitecture: amd64\nVersion: 1.107.93\n\n";

        let router = Router::new()
            .route(
                "/debian/dists/bookworm/unstable/binary-amd64/Packages.gz",
                get(move || {
                    let b = jf_amd64_gz.clone();
                    async move { b }
                }),
            )
            .route(
                "/debian/dists/bookworm/unstable/binary-armhf/Packages.gz",
                get(move || {
                    let b = jf_armhf_gz.clone();
                    async move { b }
                }),
            )
            .route(
                "/netdata/debian/bookworm/Packages.xz",
                get(move || {
                    let b = netdata_xz.clone();
                    async move { b }
                }),
            )
            .route(
                "/notifiarr/dists/focal/main/binary-amd64/Packages",
                get(move || async move { notifiarr_plain }),
            )
            .route(
                "/tailscale/debian/dists/bookworm/main/binary-amd64/Packages",
                get(move || async move { tailscale_plain }),
            );

        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let os_file = env::temp_dir().join(format!("af-osrel-{}", uuid::Uuid::new_v4()));
        // Exercise ID_LIKE=debian fallback (e.g. Raspberry Pi OS / LMDE)
        fs::write(
            &os_file,
            "ID=raspbian\nID_LIKE=\"debian\"\nVERSION_CODENAME=bookworm\n",
        )
        .unwrap();

        let (jf_ver, _, _) = detect_latest_apt_remote_version(
            &client,
            &format!("{base}/{{distro}}"),
            "{codename}",
            "unstable",
            "jellyfin",
            "x86_64",
            &os_file,
        )
        .await
        .unwrap();
        assert_eq!(jf_ver, "2026121421+deb12");

        // armhf MUST fail closed when jellyfin-server is absent
        assert!(detect_latest_apt_remote_version(
            &client,
            &format!("{base}/{{distro}}"),
            "{codename}",
            "unstable",
            "jellyfin",
            "armhf",
            &os_file,
        )
        .await
        .is_err());

        // Netdata flat suite via .xz
        let (nd_ver, _, _) = detect_latest_apt_remote_version(
            &client,
            &format!("{base}/netdata"),
            "{distro}/{codename}",
            "",
            "netdata",
            "x86_64",
            &os_file,
        )
        .await
        .unwrap();
        assert_eq!(nd_ver, "2.13.0.573.nightly");

        // Notifiarr tilde dpkg version
        let (nf_ver, _, _) = detect_latest_apt_remote_version(
            &client,
            &format!("{base}/notifiarr"),
            "focal",
            "main",
            "notifiarr",
            "x86_64",
            &os_file,
        )
        .await
        .unwrap();
        assert_eq!(nf_ver, "0.10.2~3770");

        // Tailscale unstable
        let (ts_ver, _, _) = detect_latest_apt_remote_version(
            &client,
            &format!("{base}/tailscale/{{distro}}"),
            "{codename}",
            "main",
            "tailscale",
            "x86_64",
            &os_file,
        )
        .await
        .unwrap();
        assert_eq!(ts_ver, "1.107.93");

        let _ = fs::remove_file(&os_file);
        server.abort();
    }

    #[test]
    fn apt_madison_ignores_excluded_origins_and_source_packages() {
        let madison = "   netdata | 2.13.0.574.nightly | https://repository.netdata.cloud/repos/edge/ubuntu noble/ Packages
   netdata | 2.13.0.573.nightly | https://mirror.repository.netdata.cloud/repos/edge/ubuntu noble/ Packages
   netdata | 1.44.3-2build1 | http://archive.ubuntu.com/ubuntu noble/universe amd64 Packages
   netdata | 1.44.3-2build2 | http://archive.ubuntu.com/ubuntu noble-updates/universe amd64 Packages
   netdata | 9.9.9-1 | http://archive.ubuntu.com/ubuntu noble/universe Sources
   netdata-plugin | 9.9.9-1 | http://archive.ubuntu.com/ubuntu noble/universe amd64 Packages
";
        let excluded = vec!["repository.netdata.cloud".to_string()];
        assert_eq!(
            parse_apt_madison_max_version(madison, "netdata", &excluded).as_deref(),
            Some("1.44.3-2build2")
        );
        assert_eq!(
            parse_apt_madison_max_version(madison, "netdata", &[]).as_deref(),
            Some("2.13.0.574.nightly")
        );
        let edge_only = "   netdata | 2.13.0.574.nightly | https://repository.netdata.cloud/repos/edge/ubuntu noble/ Packages\n";
        assert_eq!(
            parse_apt_madison_max_version(edge_only, "netdata", &excluded),
            None
        );
    }

    #[test]
    fn leaving_nightly_apt_apps_use_their_declared_stable_source() {
        let catalog: std::collections::BTreeMap<String, af_models::PackageAutomation> =
            serde_json::from_str(crate::EMBEDDED_AUTOMATION_JSON)
                .expect("EMBEDDED_AUTOMATION_JSON must parse");
        for (name, source, repo) in [
            ("grafana", "apt_remote", "https://apt.grafana.com"),
            (
                "jellyfin",
                "apt_remote",
                "https://repo.jellyfin.org/{distro}",
            ),
            (
                "tailscale",
                "apt_remote",
                "https://pkgs.tailscale.com/stable/{distro}",
            ),
            ("netdata", "apt", ""),
        ] {
            let mut pkg = Package {
                name: name.to_string(),
                ..Default::default()
            };
            af_models::merge_package_automation(&mut pkg, &catalog[name]);
            assert_eq!(pkg.update_source, "apt", "{name}: Stable discovers via apt");
            pkg.selected_channel = af_models::UPDATE_CHANNEL_STABLE.to_string();
            pkg.installed_channel = af_models::UPDATE_CHANNEL_STABLE.to_string();
            let stable_key =
                canonical_update_source_key("https://api.github.com", &pkg_discovery(&pkg));
            assert!(af_models::leaving_nightly_stable_discovery(&pkg).is_none());

            pkg.installed_channel = af_models::UPDATE_CHANNEL_NIGHTLY.to_string();
            let discovery = pkg_discovery(&pkg);
            let leaving = af_models::leaving_nightly_stable_discovery(&discovery)
                .unwrap_or_else(|| panic!("{name}: leaving override"));
            assert_eq!(leaving.update_source, source, "{name}");
            assert_eq!(leaving.update_repo_url, repo, "{name}");
            leaving.validate().unwrap();
            let leaving_key = canonical_update_source_key("https://api.github.com", &discovery);
            assert_ne!(stable_key, leaving_key, "{name}");
            assert!(leaving_key.contains("|leaving#"), "{name}: {leaving_key}");
            assert!(
                !leaving_key.ends_with("|nightly"),
                "{name}: still a Stable-channel key: {leaving_key}"
            );
        }
    }

    fn pkg_discovery(pkg: &Package) -> Package {
        af_models::package_for_discovery(pkg)
    }

    #[tokio::test]
    #[ignore = "live network probe of the Stable sources used while leaving Nightly; run explicitly with --ignored --nocapture"]
    async fn live_probe_leaving_nightly_stable_sources() {
        let catalog: std::collections::BTreeMap<String, af_models::PackageAutomation> =
            serde_json::from_str(crate::EMBEDDED_AUTOMATION_JSON)
                .expect("EMBEDDED_AUTOMATION_JSON must parse");
        let client = build_github_http_client();
        let mut failures = Vec::new();
        for (name, automation) in &catalog {
            let Some(leaving) = automation
                .channels
                .get(af_models::UPDATE_CHANNEL_NIGHTLY)
                .and_then(|spec| spec.leaving_stable_discovery.as_ref())
            else {
                continue;
            };
            let mut pkg = Package {
                name: name.clone(),
                selected_channel: af_models::UPDATE_CHANNEL_STABLE.to_string(),
                installed_channel: af_models::UPDATE_CHANNEL_NIGHTLY.to_string(),
                ..Default::default()
            };
            af_models::merge_package_automation(&mut pkg, automation);
            let discovery = af_models::package_for_discovery(&pkg);
            match detect_latest_version(&client, "https://api.github.com", &discovery).await {
                Ok((version, url, _)) => {
                    println!("{name}: {} -> {version} {url}", leaving.update_source)
                }
                Err(error) => {
                    println!("{name}: {} -> ERROR {error}", leaving.update_source);
                    // `apt` reads this host's own APT sources, which may carry
                    // no Stable build at all; only remote indexes must resolve.
                    if leaving.update_source == "apt_remote" {
                        failures.push((name.clone(), error.to_string()));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[tokio::test]
    async fn npm_two_step_discovery_fetches_dist_tags_then_version_doc() {
        let router = Router::new().fallback(|uri: axum::http::Uri| async move {
            match uri.path() {
                "/-/package/@jesec%2Fflood/dist-tags" => (
                    StatusCode::OK,
                    r#"{"latest":"0.0.0-master.01f5a4a","master":"0.0.0-master.a4c37f4"}"#
                        .to_string(),
                ),
                "/@jesec%2Fflood/0.0.0-master.a4c37f4" => (
                    StatusCode::OK,
                    serde_json::json!({
                        "name": "@jesec/flood",
                        "version": "0.0.0-master.a4c37f4",
                        "dist": {
                            "integrity": "sha512-abc123==",
                            "tarball": "https://registry.npmjs.org/@jesec/flood/-/flood-0.0.0-master.a4c37f4.tgz"
                        }
                    })
                    .to_string(),
                ),
                other => (StatusCode::NOT_FOUND, format!("unexpected path: {other}")),
            }
        });
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver, url, _) =
            detect_latest_npm_version_from_registry(&client, &base, "@jesec/flood", "master")
                .await
                .unwrap();
        assert_eq!(ver, "0.0.0-master.a4c37f4");
        assert_eq!(
            url,
            "https://www.npmjs.com/package/@jesec/flood/v/0.0.0-master.a4c37f4"
        );

        // `latest` dist-tag must be rejected for nightly npm discovery
        assert!(
            detect_latest_npm_version_from_registry(&client, &base, "@jesec/flood", "latest")
                .await
                .is_err()
        );

        server.abort();
    }

    #[tokio::test]
    async fn oci_vaultwarden_multiarch_and_digest_verification() {
        let rev = "d181d2a21234567890abcdef1234567890abcdef";
        let cfg_body = serde_json::json!({
            "os": "linux",
            "architecture": "amd64",
            "config": {
                "Labels": {
                    "org.opencontainers.image.version": "1.37.5-d181d2a2",
                    "org.opencontainers.image.revision": rev,
                    "org.opencontainers.image.created": "2026-12-16T00:00:00Z"
                }
            }
        })
        .to_string();
        let cfg_digest = sha256_prefixed(cfg_body.as_bytes());
        let plat_body = serde_json::json!({
            "config": {"digest": cfg_digest},
            "layers": []
        })
        .to_string();
        let plat_digest = sha256_prefixed(plat_body.as_bytes());
        let index_body = serde_json::json!({
            "manifests": [
                {"digest": plat_digest, "platform": {"os": "linux", "architecture": "amd64"}}
            ]
        })
        .to_string();

        let plat_path = format!("/v2/dani-garcia/vaultwarden/manifests/{plat_digest}");
        let cfg_path = format!("/v2/dani-garcia/vaultwarden/blobs/{cfg_digest}");
        let router = Router::new()
            .route("/token", get(|| async { r#"{"token":"pull-tok"}"# }))
            .route(
                "/v2/dani-garcia/vaultwarden/manifests/testing",
                get(move || {
                    let b = index_body.clone();
                    async move { b }
                }),
            )
            .route(
                &plat_path,
                get(move || {
                    let b = plat_body.clone();
                    async move { b }
                }),
            )
            .route(
                &cfg_path,
                get(move || {
                    let b = cfg_body.clone();
                    async move { b }
                }),
            );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver, url, obs) = detect_latest_oci_image_version(
            &client,
            &format!("{base}/dani-garcia/vaultwarden"),
            "testing",
            "dani-garcia/vaultwarden",
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(ver, "1.37.5-d181d2a2");
        assert_eq!(
            url,
            format!("https://github.com/dani-garcia/vaultwarden/commit/{rev}")
        );
        assert_eq!(obs, "2026-12-16T00:00:00Z");

        // arm64 manifest missing -> fails closed
        assert!(detect_latest_oci_image_version(
            &client,
            &format!("{base}/dani-garcia/vaultwarden"),
            "testing",
            "dani-garcia/vaultwarden",
            "aarch64",
        )
        .await
        .is_err());

        server.abort();
    }

    #[tokio::test]
    async fn grafana_nightly_sorts_by_debian_order_and_falls_back_when_deb_missing() {
        let valid_sha = "b".repeat(64);
        let sha_for_pkg = valid_sha.clone();
        let router = Router::new()
            .route(
                "/api/grafana/versions",
                get(|| async {
                    serde_json::json!({
                        "items": [
                            {"version": "13.4.0", "channels": {"stable": true}},
                            {"version": "13.4.0-49939552719", "channels": {"nightly": true}, "releaseDate": "2026-12-15T00:00:00Z"},
                            {"version": "13.4.0-49950000000", "channels": {"nightly": true}, "releaseDate": "2026-12-16T00:00:00Z"},
                            {"version": "13.5.0-1", "channels": {"nightly": true}, "releaseDate": "2026-12-17T00:00:00Z"}
                        ]
                    })
                    .to_string()
                }),
            )
            // Newest build 13.5.0-1 has no amd64 deb yet -> must fall back to 13.4.0-49950000000
            .route(
                "/api/grafana/versions/13.5.0-1/packages",
                get(|| async { serde_json::json!({"items": []}).to_string() }),
            )
            .route(
                "/api/grafana/versions/13.4.0-49950000000/packages",
                get(move || {
                    let s = sha_for_pkg.clone();
                    async move {
                        serde_json::json!({
                            "items": [
                                {"os": "deb", "arch": "amd64", "sha256": s, "url": "https://dl.grafana.com/oss/release/grafana_13.4.0-49950000000_amd64.deb"}
                            ]
                        })
                        .to_string()
                    }
                }),
            );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver, _, obs) = detect_latest_grafana_nightly_version(
            &client,
            &format!("{base}/api/grafana/versions"),
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(ver, "13.4.0-49950000000");
        assert_eq!(obs, "2026-12-16T00:00:00Z");

        server.abort();
    }

    #[tokio::test]
    async fn gitea_nightly_sends_user_agent_and_verifies_sigstore_cert_and_digest() {
        let commit = "16dd9ee2a243503cec801788c0b041fddb0161d2";
        let mut fake_der = Vec::new();
        fake_der.extend_from_slice(
            b"go-gitea/gitea/.github/workflows/release-nightly.yml@refs/heads/main",
        );
        // Fulcio OID 1.3.6.1.4.1.57264.1.13 + OCTET STRING(42) + UTF8String(40) + commit
        fake_der.extend_from_slice(&[
            0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xbf, 0x30, 0x01, 0x0d, 0x04, 0x2a,
            0x0c, 0x28,
        ]);
        fake_der.extend_from_slice(commit.as_bytes());
        let cert_b64 = base64::engine::general_purpose::STANDARD.encode(&fake_der);
        let digest_b64 = base64::engine::general_purpose::STANDARD.encode([0x42u8; 32]);

        let valid_bundle = serde_json::json!({
            "verificationMaterial": {"certificate": {"rawBytes": cert_b64}},
            "messageSignature": {
                "messageDigest": {"algorithm": "SHA2_256", "digest": digest_b64}
            }
        })
        .to_string();

        // Missing messageDigest must fail closed
        let missing_digest_bundle = serde_json::json!({
            "verificationMaterial": {"certificate": {"rawBytes": cert_b64}}
        })
        .to_string();
        assert!(
            extract_gitea_nightly_commit_from_sigstore(missing_digest_bundle.as_bytes()).is_err()
        );

        let router = Router::new().route(
            "/gitea/main-nightly/gitea-main-nightly-linux-amd64.sigstore.json",
            get(move |headers: HeaderMap| {
                let b = valid_bundle.clone();
                async move {
                    let ua = headers
                        .get(reqwest::header::USER_AGENT)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if ua != "AetherFlow-Updater" {
                        return (StatusCode::FORBIDDEN, "missing UA".to_string());
                    }
                    (StatusCode::OK, b)
                }
            }),
        );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (got_commit, url, _) = detect_latest_gitea_nightly_revision(
            &client,
            &format!("{base}/gitea/main-nightly"),
            "go-gitea/gitea",
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(got_commit, commit);
        assert_eq!(
            url,
            format!("https://github.com/go-gitea/gitea/commit/{commit}")
        );

        server.abort();
    }

    #[tokio::test]
    async fn kasmvnc_preview_verifies_sibling_sha256_and_rejects_bullseye_focal_and_armhf() {
        let sha40 = "427f1df01244e072da1e606c1497a2596e9e5081";
        let deb_name = format!(
            "kasmvncserver_portable_1.5.3_master_{}_adapters_amd64.deb",
            &sha40[..6]
        );
        let html =
            format!(r#"<html><body><a href="/kasmvnc/{sha40}/{deb_name}">amd64</a></body></html>"#);
        let sha_manifest = format!("{}  {deb_name}\n", "c".repeat(64));
        let sha_route = format!(
            "/kasmvnc/{sha40}/kasmvncserver_portable_1.5.3_master_{}_adapters_amd64.sha256",
            &sha40[..6]
        );

        let router = Router::new()
            .route(
                "/kasmvnc/preview-builds/index.html",
                get(move || {
                    let h = html.clone();
                    async move { h }
                }),
            )
            .route(
                &sha_route,
                get(move || {
                    let s = sha_manifest.clone();
                    async move { s }
                }),
            );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let index_url = format!("{base}/kasmvnc/preview-builds/index.html");

        let os_ok = env::temp_dir().join(format!("af-kasm-os-ok-{}", uuid::Uuid::new_v4()));
        fs::write(&os_ok, "ID=debian\nVERSION_CODENAME=bookworm\n").unwrap();
        let (ver, url, _) = detect_latest_kasmvnc_preview_version_with_os_release(
            &client,
            &index_url,
            "kasmtech/KasmVNC",
            "x86_64",
            &os_ok,
        )
        .await
        .unwrap();
        assert_eq!(ver, format!("1.5.3-{sha40}"));
        assert_eq!(
            url,
            format!("https://github.com/kasmtech/KasmVNC/commit/{sha40}")
        );

        // Reject armhf
        assert!(detect_latest_kasmvnc_preview_version_with_os_release(
            &client,
            &index_url,
            "kasmtech/KasmVNC",
            "armhf",
            &os_ok,
        )
        .await
        .is_err());

        // Reject Debian bullseye and Ubuntu focal before hitting network
        let os_bullseye = env::temp_dir().join(format!("af-kasm-os-bull-{}", uuid::Uuid::new_v4()));
        fs::write(&os_bullseye, "ID=debian\nVERSION_CODENAME=bullseye\n").unwrap();
        let err_bull = detect_latest_kasmvnc_preview_version_with_os_release(
            &client,
            &index_url,
            "kasmtech/KasmVNC",
            "x86_64",
            &os_bullseye,
        )
        .await
        .unwrap_err();
        assert!(err_bull.to_string().contains("OpenSSL 3"));

        let os_focal = env::temp_dir().join(format!("af-kasm-os-focal-{}", uuid::Uuid::new_v4()));
        fs::write(&os_focal, "ID=ubuntu\nVERSION_CODENAME=focal\n").unwrap();
        let err_focal = detect_latest_kasmvnc_preview_version_with_os_release(
            &client,
            &index_url,
            "kasmtech/KasmVNC",
            "x86_64",
            &os_focal,
        )
        .await
        .unwrap_err();
        assert!(err_focal.to_string().contains("OpenSSL 3"));

        let _ = fs::remove_file(&os_ok);
        let _ = fs::remove_file(&os_bullseye);
        let _ = fs::remove_file(&os_focal);
        server.abort();
    }

    #[tokio::test]
    async fn servarr_nightly_accepts_only_develop_or_non_prerelease_stable_branch() {
        let valid_sha = format!("sha256:{}", "a".repeat(64));
        let make_release =
            |version: &str, prerelease: bool, asset_name: &str| GitHubReleaseResponse {
                tag_name: format!("v{version}"),
                html_url: String::new(),
                prerelease,
                draft: false,
                created_at: String::new(),
                published_at: String::new(),
                assets: vec![GitHubReleaseAsset {
                    name: asset_name.to_string(),
                    browser_download_url: String::new(),
                    digest: Some(valid_sha.clone()),
                }],
            };

        for (repo, title, stable_branch, wrong_stable_branch) in [
            ("Sonarr/Sonarr", "Sonarr", "main", "master"),
            ("Radarr/Radarr", "Radarr", "master", "main"),
            ("Lidarr/Lidarr", "Lidarr", "master", "main"),
            ("Prowlarr/Prowlarr", "Prowlarr", "master", "main"),
        ] {
            let ver = "4.0.15.3000";
            let asset = |branch: &str| format!("{title}.{branch}.{ver}.linux-x64.tar.gz");

            // Prerelease with only `plugins` or `nightly` asset -> rejected
            assert!(
                !github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_release(ver, true, &asset("plugins")),
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject plugins prerelease"
            );
            assert!(
                !github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_release(ver, true, &asset("nightly")),
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject nightly-branch prerelease"
            );

            // `develop` prerelease -> accepted
            assert!(
                github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_release(ver, true, &asset("develop")),
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must accept develop prerelease"
            );

            // Stable-branch asset on a non-prerelease -> accepted
            assert!(
                github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_release(ver, false, &asset(stable_branch)),
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must accept {stable_branch} on non-prerelease"
            );

            // Stable-branch asset on a prerelease -> rejected
            assert!(
                !github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_release(ver, true, &asset(stable_branch)),
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject {stable_branch} on prerelease"
            );

            // Wrong app's stable branch on a non-prerelease -> rejected
            assert!(
                !github_nightly_release_has_verified_host_arch_asset(
                    repo,
                    &make_release(ver, false, &asset(wrong_stable_branch)),
                    ver,
                    None,
                    "x86_64",
                ),
                "{repo} must reject wrong stable branch {wrong_stable_branch}"
            );
        }

        // End-to-end nightly discovery skips higher `plugins`/`nightly` and prerelease-`main`
        // releases and picks the highest valid `develop` or non-prerelease `main` release.
        let sha_for_srv = valid_sha.clone();
        let router = Router::new().route(
            "/repos/Sonarr/Sonarr/releases",
            get(move || {
                let s = sha_for_srv.clone();
                async move {
                    serde_json::json!([
                        {
                            "tag_name": "v4.0.18.3010",
                            "prerelease": true,
                            "draft": false,
                            "assets": [{
                                "name": "Sonarr.plugins.4.0.18.3010.linux-x64.tar.gz",
                                "digest": s
                            }]
                        },
                        {
                            "tag_name": "v4.0.17.3009",
                            "prerelease": true,
                            "draft": false,
                            "assets": [{
                                "name": "Sonarr.nightly.4.0.17.3009.linux-x64.tar.gz",
                                "digest": s
                            }]
                        },
                        {
                            "tag_name": "v4.0.16.3008",
                            "prerelease": true,
                            "draft": false,
                            "assets": [{
                                "name": "Sonarr.main.4.0.16.3008.linux-x64.tar.gz",
                                "digest": s
                            }]
                        },
                        {
                            "tag_name": "v4.0.15.3005",
                            "prerelease": true,
                            "draft": false,
                            "assets": [{
                                "name": "Sonarr.develop.4.0.15.3005.linux-x64.tar.gz",
                                "digest": s
                            }]
                        },
                        {
                            "tag_name": "v4.0.14.2900",
                            "prerelease": false,
                            "draft": false,
                            "assets": [{
                                "name": "Sonarr.main.4.0.14.2900.linux-x64.tar.gz",
                                "digest": s
                            }]
                        }
                    ])
                    .to_string()
                }
            }),
        );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (nightly_ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            "Sonarr/Sonarr",
            "nightly",
            "",
            "",
            "semver",
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(nightly_ver, "4.0.15.3005");

        // Stable channel discovery still resolves the non-prerelease release unchanged
        let (stable_ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            "Sonarr/Sonarr",
            "stable",
            "",
            "",
            "semver",
            "x86_64",
        )
        .await
        .unwrap();
        assert_eq!(stable_ver, "4.0.14.2900");

        server.abort();
    }

    fn load_selfhosted_gap_discovery_package(app: &str, channel: &str) -> Package {
        let automation: std::collections::BTreeMap<String, af_models::PackageAutomation> =
            serde_json::from_str(crate::EMBEDDED_AUTOMATION_JSON)
                .expect("EMBEDDED_AUTOMATION_JSON must parse");
        let entry = automation
            .get(app)
            .unwrap_or_else(|| panic!("missing automation entry for {app}"));
        let mut pkg = Package {
            name: app.to_string(),
            selected_channel: channel.to_string(),
            ..Default::default()
        };
        af_models::merge_package_automation(&mut pkg, entry);
        af_models::package_for_discovery(&pkg)
    }

    #[tokio::test]
    async fn stable_discovery_skips_non_server_rolling_and_asset_less_selfhosted_gap_tags() {
        let valid_sha = format!("sha256:{}", "a".repeat(64));
        let github_cases: Vec<(&str, &str, serde_json::Value, &str)> = vec![
            (
                "trilium",
                "TriliumNext/Trilium",
                serde_json::json!([
                    // web-clipper releases carry a higher SemVer (1.1.1 > 0.108.1).
                    {"tag_name": "web-clipper-v1.1.1", "prerelease": false, "draft": false, "published_at": "2026-12-15T00:00:00Z",
                     "assets": [{"name": "trilium-web-clipper-chrome-1.1.1.zip", "digest": valid_sha}]},
                    {"tag_name": "nightly", "prerelease": false, "draft": false, "published_at": "2026-12-19T00:00:00Z", "assets": []},
                    {"tag_name": "v0.108.1", "prerelease": false, "draft": false, "published_at": "2026-12-12T00:00:00Z",
                     "assets": [{"name": "TriliumNotes-Server-v0.108.1-linux-x64.tar.xz", "digest": valid_sha}]},
                    {"tag_name": "v0.108.0-rc.1", "prerelease": true, "draft": false, "published_at": "2026-12-01T00:00:00Z", "assets": []},
                    {"tag_name": "v0.108.0", "prerelease": false, "draft": false, "published_at": "2026-12-05T00:00:00Z", "assets": []}
                ]),
                "0.108.1",
            ),
            (
                "stash",
                "stashapp/stash",
                serde_json::json!([
                    // The rolling latest_develop tag must never be Stable, even if mis-flagged.
                    {"tag_name": "latest_develop", "prerelease": false, "draft": false, "published_at": "2026-12-19T00:00:00Z",
                     "assets": [{"name": "stash-linux", "digest": valid_sha}]},
                    {"tag_name": "v0.32.1", "prerelease": false, "draft": false, "published_at": "2026-11-01T00:00:00Z",
                     "assets": [{"name": "stash-linux", "digest": valid_sha}]},
                    {"tag_name": "v0.32.0", "prerelease": false, "draft": false, "published_at": "2026-10-01T00:00:00Z", "assets": []}
                ]),
                "0.32.1",
            ),
            (
                "upsnap",
                "seriousm4x/UpSnap",
                serde_json::json!([
                    {"tag_name": "5.8.0-beta.0", "prerelease": true, "draft": false, "assets": []},
                    {"tag_name": "5.7.5", "prerelease": false, "draft": false, "published_at": "2026-11-12T00:00:00Z",
                     "assets": [{"name": "UpSnap_5.7.5_linux_amd64.zip", "digest": valid_sha}]},
                    {"tag_name": "5.7.4", "prerelease": false, "draft": false, "published_at": "2026-10-12T00:00:00Z", "assets": []}
                ]),
                "5.7.5",
            ),
            (
                "mylar3",
                "MylarComics/mylar3",
                serde_json::json!([
                    {"tag_name": "v0.11.0", "prerelease": false, "draft": false, "published_at": "2026-10-10T00:00:00Z", "assets": []},
                    {"tag_name": "v0.10.0", "prerelease": false, "draft": false, "published_at": "2026-08-10T00:00:00Z", "assets": []}
                ]),
                "0.11.0",
            ),
            (
                "photoprism",
                "photoprism/photoprism",
                serde_json::json!([
                    // An older build date published later must not win.
                    {"tag_name": "261007-65faaae5d", "prerelease": false, "draft": false, "published_at": "2026-11-05T00:00:00Z",
                     "assets": [{"name": "photoprism_261007-65faaae5d-linux-amd64.tar.gz", "digest": valid_sha}]},
                    {"tag_name": "preview", "prerelease": false, "draft": false, "published_at": "2026-12-01T00:00:00Z", "assets": []},
                    {"tag_name": "261029-963b58c50", "prerelease": false, "draft": false, "published_at": "2026-10-29T00:00:00Z",
                     "assets": [{"name": "photoprism_261029-963b58c50-linux-amd64.tar.gz", "digest": valid_sha}]},
                    {"tag_name": "251130-b3068414c", "prerelease": false, "draft": false, "published_at": "2025-11-30T00:00:00Z", "assets": []}
                ]),
                "261029-963b58c50",
            ),
            (
                "miniflux",
                "miniflux/v2",
                serde_json::json!([
                    // Go module mirror tag v2.3.8 and asset-less 2.3.7 must both be skipped.
                    {"tag_name": "v2.3.8", "prerelease": false, "draft": false, "published_at": "2026-12-16T00:00:00Z",
                     "assets": [{"name": "miniflux-linux-amd64", "digest": valid_sha}, {"name": "miniflux-linux-arm64", "digest": valid_sha}]},
                    {"tag_name": "2.3.7", "prerelease": false, "draft": false, "published_at": "2026-12-15T00:00:00Z", "assets": []},
                    {"tag_name": "2.3.6", "prerelease": false, "draft": false, "published_at": "2026-12-10T00:00:00Z",
                     "assets": [{"name": "miniflux-linux-amd64", "digest": valid_sha}, {"name": "miniflux-linux-arm64", "digest": valid_sha}]}
                ]),
                "2.3.6",
            ),
        ];

        let mut router = Router::new();
        for (_, repo, payload, _) in &github_cases {
            let body = payload.to_string();
            router = router.route(
                &format!("/repos/{repo}/releases"),
                get(move || {
                    let body = body.clone();
                    async move { body }
                }),
            );
        }
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        for (app, expected_repo, _, expected_ver) in &github_cases {
            let discovery = load_selfhosted_gap_discovery_package(app, "stable");
            assert_eq!(discovery.update_source, "github", "{app}");
            assert_eq!(discovery.update_repo, *expected_repo, "{app}");
            let (ver, _, _) = detect_latest_version(&client, &base, &discovery)
                .await
                .unwrap_or_else(|err| panic!("stable discovery failed for {app}: {err}"));
            assert_eq!(ver, *expected_ver, "wrong stable version for {app}");
        }

        assert!(
            crate::workers::package_updates::versioning::is_newer_version_scalar_for_source(
                "261007-65faaae5d",
                "261029-963b58c50",
                "github"
            )
        );
        assert!(
            !crate::workers::package_updates::versioning::is_newer_version_scalar_for_source(
                "261029-963b58c50",
                "261007-65faaae5d",
                "github"
            )
        );
        server.abort();
    }

    #[tokio::test]
    async fn upsnap_nightly_channel_selects_beta_with_verified_host_arch_zip() {
        let discovery = load_selfhosted_gap_discovery_package("upsnap", "nightly");
        assert_eq!(discovery.update_source, "github");
        assert_eq!(discovery.update_repo, "seriousm4x/UpSnap");
        let spec = discovery
            .active_channel_spec
            .as_ref()
            .expect("upsnap nightly spec");

        let valid_sha = format!("sha256:{}", "b".repeat(64));
        let router = Router::new().route(
            "/repos/seriousm4x/UpSnap/releases",
            get(move || {
                let s = valid_sha.clone();
                async move {
                    serde_json::json!([
                        // A higher beta without a host-arch digest must be skipped.
                        {"tag_name": "5.9.0-beta.0", "prerelease": true, "draft": false,
                         "assets": [{"name": "UpSnap_5.9.0-beta.0_linux_amd64.zip"}]},
                        // A beta whose only digested asset is for another arch must be skipped.
                        {"tag_name": "5.8.1-beta.0", "prerelease": true, "draft": false,
                         "assets": [{"name": "UpSnap_5.8.1-beta.0_linux_arm64.zip", "digest": s}]},
                        {"tag_name": "5.8.0-beta.0", "prerelease": true, "draft": false,
                         "assets": [{"name": "UpSnap_5.8.0-beta.0_linux_amd64.zip", "digest": s}]},
                        {"tag_name": "5.7.5", "prerelease": false, "draft": false,
                         "assets": [{"name": "UpSnap_5.7.5_linux_amd64.zip", "digest": s}]}
                    ])
                    .to_string()
                }
            }),
        );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "x86_64",
        )
        .await
        .expect("upsnap nightly discovery should succeed");
        assert_eq!(ver, "5.8.0-beta.0");
        server.abort();
    }

    #[tokio::test]
    async fn memos_nightly_channel_selects_rc_with_verified_host_arch_tarball() {
        let discovery = load_selfhosted_gap_discovery_package("memos", "nightly");
        assert_eq!(discovery.update_source, "github");
        assert_eq!(discovery.update_repo.to_ascii_lowercase(), "usememos/memos");
        let spec = discovery
            .active_channel_spec
            .as_ref()
            .expect("memos nightly spec");

        let valid_sha = format!("sha256:{}", "c".repeat(64));
        let route = format!("/repos/{}/releases", discovery.update_repo);
        let router = Router::new().route(
            &route,
            get(move || {
                let s = valid_sha.clone();
                async move {
                    serde_json::json!([
                        // A newer RC still being published (no assets yet) must be skipped.
                        {"tag_name": "v26.13.0-rc.1", "prerelease": true, "draft": false,
                         "assets": []},
                        // An RC whose only digested asset is for another arch must be skipped.
                        {"tag_name": "v26.12.0-rc.2", "prerelease": true, "draft": false,
                         "assets": [{"name": "memos_26.12.0-rc.2_linux_arm64.tar.gz", "digest": s}]},
                        {"tag_name": "v26.12.0-rc.1", "prerelease": true, "draft": false,
                         "assets": [{"name": "memos_26.12.0-rc.1_linux_amd64.tar.gz", "digest": s}]},
                        {"tag_name": "v26.11.3", "prerelease": false, "draft": false,
                         "assets": [{"name": "memos_26.11.3_linux_amd64.tar.gz", "digest": s}]}
                    ])
                    .to_string()
                }
            }),
        );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "x86_64",
        )
        .await
        .expect("memos nightly discovery should succeed");
        assert_eq!(ver, "26.12.0-rc.1");
        server.abort();
    }

    #[tokio::test]
    async fn bitmagnet_nightly_channel_selects_beta_with_verified_host_arch_tarball() {
        let discovery = load_selfhosted_gap_discovery_package("bitmagnet", "nightly");
        assert_eq!(discovery.update_source, "github");
        assert_eq!(
            discovery.update_repo.to_ascii_lowercase(),
            "bitmagnet-io/bitmagnet"
        );
        let spec = discovery
            .active_channel_spec
            .as_ref()
            .expect("bitmagnet nightly spec");

        let valid_sha = format!("sha256:{}", "d".repeat(64));
        let route = format!("/repos/{}/releases", discovery.update_repo);
        let router = Router::new().route(
            &route,
            get(move || {
                let s = valid_sha.clone();
                async move {
                    serde_json::json!([
                        // A newer beta still being published (no assets yet) must be skipped.
                        {"tag_name": "v0.10.2-beta.1", "prerelease": true, "draft": false,
                         "assets": []},
                        // A beta lacking a GitHub sha256 digest must be skipped even with checksums.txt.
                        {"tag_name": "v0.10.1-beta.3", "prerelease": true, "draft": false,
                         "assets": [
                             {"name": "bitmagnet_0.10.1-beta.3_linux_x86_64.tar.gz", "digest": null},
                             {"name": "bitmagnet_0.10.1-beta.3_checksums.txt", "digest": null}
                         ]},
                        // A beta whose only digested asset is arm64 must be skipped on x86_64
                        // and selected on aarch64.
                        {"tag_name": "v0.10.1-beta.2", "prerelease": true, "draft": false,
                         "assets": [{"name": "bitmagnet_0.10.1-beta.2_linux_arm64.tar.gz", "digest": s}]},
                        {"tag_name": "v0.10.1-beta.1", "prerelease": true, "draft": false,
                         "assets": [{"name": "bitmagnet_0.10.1-beta.1_linux_x86_64.tar.gz", "digest": s}]},
                        // Stable v0.10.0 carries null digests + checksums.txt; serves as fallback
                        // for architectures with no eligible beta (e.g. armhf).
                        {"tag_name": "v0.10.0", "prerelease": false, "draft": false,
                         "assets": [
                             {"name": "bitmagnet_0.10.0_linux_x86_64.tar.gz", "digest": null},
                             {"name": "bitmagnet_0.10.0_linux_arm64.tar.gz", "digest": null},
                             {"name": "bitmagnet_0.10.0_linux_arm.tar.gz", "digest": null},
                             {"name": "bitmagnet_0.10.0_checksums.txt", "digest": null}
                         ]}
                    ])
                    .to_string()
                }
            }),
        );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver_x86, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "x86_64",
        )
        .await
        .expect("bitmagnet nightly x86_64 discovery should succeed");
        assert_eq!(ver_x86, "0.10.1-beta.1");

        let (ver_arm64, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "aarch64",
        )
        .await
        .expect("bitmagnet nightly aarch64 discovery should succeed");
        assert_eq!(ver_arm64, "0.10.1-beta.2");

        let (ver_arm, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "armhf",
        )
        .await
        .expect("bitmagnet nightly armhf should fall back to stable v0.10.0 with checksums.txt");
        assert_eq!(ver_arm, "0.10.0");

        assert!(
            detect_latest_github_release_for_spec_for_arch(
                &client,
                &base,
                &discovery.update_repo,
                &discovery.update_channel,
                &spec.tag_pattern,
                &spec.asset_pattern,
                &spec.version_scheme,
                "riscv64",
            )
            .await
            .is_err(),
            "unsupported arch must fail closed for bitmagnet nightly"
        );
        server.abort();
    }

    #[tokio::test]
    async fn bitmagnet_stable_channel_discovers_release_with_null_digests_and_checksums() {
        let discovery = load_selfhosted_gap_discovery_package("bitmagnet", "stable");
        assert_eq!(discovery.update_source, "github");
        assert_eq!(
            discovery.update_repo.to_ascii_lowercase(),
            "bitmagnet-io/bitmagnet"
        );

        let valid_sha = format!("sha256:{}", "e".repeat(64));
        let route = format!("/repos/{}/releases", discovery.update_repo);
        let router = Router::new().route(
            &route,
            get(move || {
                let s = valid_sha.clone();
                async move {
                    serde_json::json!([
                        {"tag_name": "v0.10.1-beta.1", "prerelease": true, "draft": false,
                         "published_at": "2026-12-10T00:00:00Z",
                         "assets": [
                             {"name": "bitmagnet_0.10.1-beta.1_linux_x86_64.tar.gz", "digest": s},
                             {"name": "bitmagnet_0.10.1-beta.1_checksums.txt", "digest": s}
                         ]},
                        {"tag_name": "v0.10.0", "prerelease": false, "draft": false,
                         "published_at": "2025-11-01T00:00:00Z",
                         "assets": [
                             {"name": "bitmagnet_0.10.0_linux_x86_64.tar.gz", "digest": null},
                             {"name": "bitmagnet_0.10.0_linux_arm64.tar.gz", "digest": null},
                             {"name": "bitmagnet_0.10.0_checksums.txt", "digest": null}
                         ]}
                    ])
                    .to_string()
                }
            }),
        );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver, _, _) = detect_latest_version(&client, &base, &discovery)
            .await
            .expect("bitmagnet stable discovery with null digests + checksums.txt must succeed");
        assert_eq!(ver, "0.10.0");
        server.abort();
    }

    #[tokio::test]
    async fn homebox_nightly_channel_selects_rc_with_verified_host_arch_tarball() {
        let discovery = load_selfhosted_gap_discovery_package("homebox", "nightly");
        assert_eq!(discovery.update_source, "github");
        assert_eq!(
            discovery.update_repo.to_ascii_lowercase(),
            "sysadminsmedia/homebox"
        );
        let spec = discovery
            .active_channel_spec
            .as_ref()
            .expect("homebox nightly spec");

        let valid_sha = format!("sha256:{}", "f".repeat(64));
        let route = format!("/repos/{}/releases", discovery.update_repo);
        let router = Router::new().route(
            &route,
            get(move || {
                let s = valid_sha.clone();
                async move {
                    serde_json::json!([
                        // A newer RC with no assets (like historical v0.22.0-rc.1) must be skipped.
                        {"tag_name": "v0.28.0-rc.1", "prerelease": true, "draft": false,
                         "assets": []},
                        // An RC whose only digested asset is arm64 must be skipped on x86_64
                        // and selected on aarch64.
                        {"tag_name": "v0.27.2-rc.2", "prerelease": true, "draft": false,
                         "assets": [{"name": "homebox_Linux_arm64.tar.gz", "digest": s}]},
                        {"tag_name": "v0.27.2-rc.1", "prerelease": true, "draft": false,
                         "assets": [
                             {"name": "homebox_Linux_x86_64.tar.gz", "digest": s},
                             {"name": "homebox_Linux_riscv64.tar.gz", "digest": s}
                         ]},
                        {"tag_name": "v0.27.1", "prerelease": false, "draft": false,
                         "assets": [{"name": "homebox_Linux_x86_64.tar.gz", "digest": s}]},
                        {"tag_name": "v0.22.0-rc.1", "prerelease": true, "draft": false,
                         "assets": []}
                    ])
                    .to_string()
                }
            }),
        );
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver_x86, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "x86_64",
        )
        .await
        .expect("homebox nightly x86_64 discovery should succeed");
        assert_eq!(ver_x86, "0.27.2-rc.1");

        let (ver_arm64, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "aarch64",
        )
        .await
        .expect("homebox nightly aarch64 discovery should succeed");
        assert_eq!(ver_arm64, "0.27.2-rc.2");

        let (ver_riscv64, _, _) = detect_latest_github_release_for_spec_for_arch(
            &client,
            &base,
            &discovery.update_repo,
            &discovery.update_channel,
            &spec.tag_pattern,
            &spec.asset_pattern,
            &spec.version_scheme,
            "riscv64",
        )
        .await
        .expect("homebox nightly riscv64 discovery should succeed");
        assert_eq!(ver_riscv64, "0.27.2-rc.1");

        assert!(
            detect_latest_github_release_for_spec_for_arch(
                &client,
                &base,
                &discovery.update_repo,
                &discovery.update_channel,
                &spec.tag_pattern,
                &spec.asset_pattern,
                &spec.version_scheme,
                "armv7l",
            )
            .await
            .is_err(),
            "armv7l is not supported by installpackage-homebox and must fail closed"
        );
        server.abort();
    }

    #[tokio::test]
    async fn actualbudget_nightly_channel_selects_npm_nightly_dist_tag() {
        let discovery = load_selfhosted_gap_discovery_package("actualbudget", "nightly");
        assert_eq!(discovery.update_source, "npm");
        assert_eq!(discovery.update_package, "@actual-app/sync-server");
        let spec = discovery
            .active_channel_spec
            .as_ref()
            .expect("actualbudget nightly spec");
        assert_eq!(spec.npm_dist_tag, "nightly");

        let router = Router::new().fallback(|uri: axum::http::Uri| async move {
            match uri.path() {
                "/-/package/@actual-app%2Fsync-server/dist-tags" => (
                    StatusCode::OK,
                    r#"{"latest":"27.0.0","nightly":"27.1.0-nightly.20261221"}"#.to_string(),
                ),
                "/@actual-app%2Fsync-server/27.1.0-nightly.20261221" => (
                    StatusCode::OK,
                    serde_json::json!({
                        "name": "@actual-app/sync-server",
                        "version": "27.1.0-nightly.20261221",
                        "dist": {
                            "integrity": "sha512-actualnightly==",
                            "tarball": "https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-27.1.0-nightly.20261221.tgz"
                        }
                    })
                    .to_string(),
                ),
                other => (StatusCode::NOT_FOUND, format!("unexpected path: {other}")),
            }
        });
        let (base, server) = start_mock_http(router).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (ver, url, _) = detect_latest_npm_version_from_registry(
            &client,
            &base,
            &discovery.update_package,
            &spec.npm_dist_tag,
        )
        .await
        .expect("actualbudget nightly npm dist-tag discovery should succeed");
        assert_eq!(ver, "27.1.0-nightly.20261221");
        assert_eq!(
            url,
            "https://www.npmjs.com/package/@actual-app/sync-server/v/27.1.0-nightly.20261221"
        );
        server.abort();
    }

    #[tokio::test]
    async fn mylar3_nightly_channel_selects_git_nightly_branch_head() {
        let discovery = load_selfhosted_gap_discovery_package("mylar3", "nightly");
        assert_eq!(discovery.update_source, "git");
        assert_eq!(
            discovery.update_repo_url,
            "https://github.com/MylarComics/mylar3.git"
        );
        let spec = discovery
            .active_channel_spec
            .as_ref()
            .expect("mylar3 nightly spec");
        assert_eq!(spec.update_branch, "nightly");
        assert_eq!(spec.version_scheme, "commit");

        let repo_dir =
            std::env::temp_dir().join(format!("af-mylar3-nightly-git-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&repo_dir).unwrap();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(&repo_dir)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .output()
                .expect("git must execute");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        run_git(&["init", "-b", "master"]);
        std::fs::write(repo_dir.join("README.md"), "mylar3 master\n").unwrap();
        run_git(&["add", "README.md"]);
        run_git(&["commit", "-m", "master commit"]);
        let master_sha = run_git(&["rev-parse", "HEAD"]);
        run_git(&["checkout", "-b", "nightly"]);
        std::fs::write(repo_dir.join("README.md"), "mylar3 nightly\n").unwrap();
        run_git(&["add", "README.md"]);
        run_git(&["commit", "-m", "nightly commit"]);
        let nightly_sha = run_git(&["rev-parse", "HEAD"]);
        assert_ne!(master_sha, nightly_sha);

        let local_url = format!("file://{}", repo_dir.display());
        let (ver, _, _) = detect_latest_git_head_for_branch(
            &local_url,
            "MylarComics/mylar3",
            &spec.update_branch,
        )
        .await
        .expect("mylar3 git nightly branch discovery should succeed");
        assert_eq!(ver, nightly_sha);
        let _ = std::fs::remove_dir_all(&repo_dir);
    }
}
