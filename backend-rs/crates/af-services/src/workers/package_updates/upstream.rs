use super::*;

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
    let mut response = build_github_api_get_request(github, &url, github_base)
        .send()
        .await?
        .error_for_status()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            body.len() + chunk.len() <= 2 * 1024 * 1024,
            "Release metadata is too large"
        );
        body.extend_from_slice(&chunk);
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
    let (update_source, apt_package) = effective_update_source_and_apt_package(pkg);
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
                detect_latest_git_head(&repo_url, &pkg.update_repo).await
            } else {
                detect_latest_git_tag_for_channel(&repo_url, &pkg.update_repo, &pkg.update_channel)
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
    let url = resolve_git_remote_url(repo_url, repo)
        .ok_or_else(|| anyhow::anyhow!("missing repository URL"))?;

    let cache_key = git_head_cache_key(repo_url, repo);

    if let Ok(cache) = GIT_REMOTE_HEAD_CACHE.lock() {
        if let Some((head, h_url, timestamp, observed_at)) = cache.get(&cache_key) {
            if timestamp.elapsed() < Duration::from_secs(15 * 60) {
                return Ok((head.clone(), h_url.clone(), observed_at.clone()));
            }
        }
    }

    let mut command = Command::new("git");
    command.args(["ls-remote", "--exit-code", &url, "HEAD"]);
    let output = update_probe_output(command, Duration::from_secs(20)).await?;
    if !output.status.success() {
        anyhow::bail!(
            "git ls-remote HEAD failed: {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let head = parse_git_head(&String::from_utf8_lossy(&output.stdout))?;
    let sanitized_url = sanitize_git_remote_url_for_display(&url);
    let mut clean_url = sanitized_url.trim_end_matches(".git").to_string();
    if clean_url.is_empty() && !repo.trim().is_empty() {
        clean_url = format!("https://github.com/{}", repo.trim());
    }
    let res = (
        head,
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&format!(
            "{}/commits/HEAD",
            clean_url
        )),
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
            af_release::lifecycle::compare_versions(v, best_ver) == std::cmp::Ordering::Less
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
        let etag_key = github_etag_cache_key(github_api_base, clean_repo, &current_url);
        let cached_conditional = lookup_github_etag_cache(&etag_key);
        let mut req = build_github_api_get_request(client, &current_url, github_api_base);
        if let Some(ref cached) = cached_conditional {
            req = req.header(reqwest::header::IF_NONE_MATCH, &cached.etag);
        }
        let resp = req.send().await?;
        let status = resp.status();

        if page_count == 1 && status == reqwest::StatusCode::NOT_FOUND && allow_latest_fallback {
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

        let headers = resp.headers().clone();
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

    if let Ok(cache) = GITHUB_RELEASE_CACHE.lock() {
        if let Some((ver, url, timestamp, observed_at)) = cache.get(&cache_key) {
            if timestamp.elapsed() < Duration::from_secs(15 * 60)
                && tag_allowed_by_channel(ver, effective_channel)
            {
                return Ok((ver.clone(), url.clone(), observed_at.clone()));
            }
        }
    }

    if is_github_api_rate_limited(github_api_base, "releases") {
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
    if repo.trim().is_empty() {
        anyhow::bail!("missing GitHub repo");
    }

    let clean_repo = repo.trim();
    let effective_channel_owned = normalize_update_channel(channel);
    let effective_channel = effective_channel_owned.as_str();
    let cache_key =
        github_release_cache_key_for_channel(github_api_base, clean_repo, effective_channel);

    if let Ok(cache) = GITHUB_RELEASE_CACHE.lock() {
        if let Some((ver, url, timestamp, observed_at)) = cache.get(&cache_key) {
            if timestamp.elapsed() < Duration::from_secs(15 * 60)
                && tag_allowed_by_channel(ver, effective_channel)
            {
                return Ok((ver.clone(), url.clone(), observed_at.clone()));
            }
        }
    }

    let is_rate_limited = is_github_api_rate_limited(github_api_base, "releases");
    if is_rate_limited {
        anyhow::bail!("GitHub API rate limit backoff active for {clean_repo}");
    }

    let is_stable = effective_channel == "stable";
    let mut best_candidate: Option<(String, String, bool, Option<chrono::DateTime<chrono::Utc>>)> =
        None;
    scan_github_releases_paginated(client, github_api_base, clean_repo, true, |page| {
        let mut page_last_eligible_version: Option<String> = None;
        for rel in &page {
            if rel.draft {
                continue;
            }
            if is_stable && rel.prerelease {
                continue;
            }
            let Some(tag) =
                af_release::lifecycle::github_package_release_tag(clean_repo, &rel.tag_name)
            else {
                continue;
            };
            let version = extract_version_or_normalized(tag);
            if version.is_empty() {
                continue;
            }

            if !tag_allowed_by_channel_for_source(&version, effective_channel, "github")
                || !tag_allowed_by_channel_for_source(tag, effective_channel, "github")
            {
                continue;
            }

            page_last_eligible_version = Some(version.clone());
            let is_pre =
                rel.prerelease || !tag_allowed_by_channel_for_source(tag, "stable", "github");
            let ts = release_timestamp(rel);
            match &best_candidate {
                None => {
                    best_candidate = Some((version, rel.html_url.clone(), is_pre, ts));
                }
                Some((current_ver, _, current_is_pre, _)) => {
                    let ord = af_release::lifecycle::compare_versions(&version, current_ver);
                    let should_replace = match ord {
                        std::cmp::Ordering::Greater => true,
                        std::cmp::Ordering::Equal => {
                            effective_channel == "prerelease" && is_pre && !*current_is_pre
                        }
                        std::cmp::Ordering::Less => false,
                    };
                    if should_replace {
                        best_candidate = Some((version, rel.html_url.clone(), is_pre, ts));
                    }
                }
            }
        }
        can_stop_github_release_pagination_early(
            &page,
            best_candidate.as_ref().map(|(v, _, _, _)| v.as_str()),
            best_candidate.as_ref().and_then(|(_, _, _, ts)| *ts),
            page_last_eligible_version.as_deref(),
        )
    })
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
    let clean_repo_url = resolve_git_remote_url(repo_url, repo)
        .ok_or_else(|| anyhow::anyhow!("missing repository URL"))?;

    let mut command = Command::new("git");
    command.args(["ls-remote", "--tags", "--refs", clean_repo_url.trim()]);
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

    let token_url = format!(
        "{}/token?scope=repository:silo-server/silo-server:pull",
        ghcr_base
    );
    let token_resp: serde_json::Value = client
        .get(&token_url)
        .header("User-Agent", "AetherFlow-Updater")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let token = token_resp
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing GHCR pull token for silo-server/silo-server"))?;

    let accept = "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";
    let reg_base = format!("{}/v2/silo-server/silo-server", ghcr_base);

    let index: serde_json::Value = client
        .get(format!("{}/manifests/latest", reg_base))
        .bearer_auth(token)
        .header("Accept", accept)
        .header("User-Agent", "AetherFlow-Updater")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let is_sha256_digest = |d: &str| {
        d.strip_prefix("sha256:")
            .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let verify_sha256_bytes = |bytes: &[u8],
                               expected_digest: &str,
                               label: &str|
     -> anyhow::Result<()> {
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
    };

    let manifest: serde_json::Value =
        if let Some(manifests) = index.get("manifests").and_then(|v| v.as_array()) {
            let plat_digest = manifests
                .iter()
                .find(|m| {
                    m.get("platform")
                        .and_then(|p| p.get("os"))
                        .and_then(|v| v.as_str())
                        == Some("linux")
                        && m.get("platform")
                            .and_then(|p| p.get("architecture"))
                            .and_then(|v| v.as_str())
                            == Some(oci_arch)
                })
                .and_then(|m| m.get("digest"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Silo Server GHCR latest image has no linux/{} manifest",
                        oci_arch
                    )
                })?;
            anyhow::ensure!(
                is_sha256_digest(plat_digest),
                "invalid Silo Server GHCR manifest digest: {}",
                plat_digest
            );
            let plat_bytes = client
                .get(format!("{}/manifests/{}", reg_base, plat_digest))
                .bearer_auth(token)
                .header("Accept", accept)
                .header("User-Agent", "AetherFlow-Updater")
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            verify_sha256_bytes(&plat_bytes, plat_digest, "Silo Server GHCR manifest")?;
            serde_json::from_slice(&plat_bytes)?
        } else {
            index
        };

    let config_digest = manifest
        .get("config")
        .and_then(|c| c.get("digest"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing config digest in Silo Server GHCR manifest"))?;
    anyhow::ensure!(
        is_sha256_digest(config_digest),
        "invalid Silo Server GHCR config digest: {}",
        config_digest
    );

    let config_bytes = client
        .get(format!("{}/blobs/{}", reg_base, config_digest))
        .bearer_auth(token)
        .header("User-Agent", "AetherFlow-Updater")
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    verify_sha256_bytes(&config_bytes, config_digest, "Silo Server GHCR config blob")?;
    let config: serde_json::Value = serde_json::from_slice(&config_bytes)?;

    let img_os = config
        .get("os")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    anyhow::ensure!(
        img_os.eq_ignore_ascii_case("linux"),
        "unexpected Silo Server GHCR image OS: {}",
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
        "unexpected Silo Server GHCR image arch: {} (expected {})",
        if img_arch.is_empty() {
            "<missing>"
        } else {
            img_arch
        },
        oci_arch
    );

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
    async fn detect_latest_silo_oci_revision_maps_aarch64_to_arm64() {
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let amd64_digest = format!("sha256:{}", "1".repeat(64));
        let arm64_cfg_body = format!(
            r#"{{"os":"linux","architecture":"arm64","config":{{"Labels":{{"org.opencontainers.image.revision":"{rev}","org.opencontainers.image.created":"2026-12-06T03:00:00Z"}}}}}}"#
        );
        let arm64_cfg = sha256_digest(&arm64_cfg_body);
        let arm64_manifest = format!(r#"{{"config":{{"digest":"{arm64_cfg}"}},"layers":[]}}"#);
        let arm64_digest = sha256_digest(&arm64_manifest);

        let res = probe_with_mock(4, "aarch64", move |path| {
            if path.starts_with("/token") {
                r#"{"token":"test-token"}"#.to_string()
            } else if path.ends_with("/manifests/latest") {
                format!(
                    r#"{{"manifests":[{{"digest":"{amd64_digest}","platform":{{"os":"linux","architecture":"amd64"}}}},{{"digest":"{arm64_digest}","platform":{{"os":"linux","architecture":"arm64"}}}}]}}"#
                )
            } else if path.ends_with(&format!("/manifests/{arm64_digest}")) {
                arm64_manifest.clone()
            } else if path.ends_with(&format!("/blobs/{arm64_cfg}")) {
                arm64_cfg_body.clone()
            } else {
                panic!("unexpected path requested for arm64 probe: {path}");
            }
        })
        .await;

        let (got_rev, got_url, got_ts) = res.expect("aarch64 -> arm64 probe should succeed");
        assert_eq!(got_rev, rev);
        assert_eq!(
            got_url,
            format!("https://github.com/Silo-Server/silo-server/commit/{rev}")
        );
        assert_eq!(got_ts, "2026-12-06T03:00:00Z");
    }

    #[tokio::test]
    async fn detect_latest_silo_oci_revision_supports_single_platform_manifest() {
        let rev = "ABCDEF0123456789ABCDEF0123456789ABCDEF01";
        let cfg_body = format!(
            r#"{{"os":"linux","architecture":"amd64","config":{{"Labels":{{"org.opencontainers.image.revision":"{rev}","org.opencontainers.image.created":"2026-12-06T04:00:00Z"}}}}}}"#
        );
        let cfg_digest = sha256_digest(&cfg_body);

        let res = probe_with_mock(3, "x86_64", move |path| {
            if path.starts_with("/token") {
                r#"{"token":"test-token"}"#.to_string()
            } else if path.ends_with("/manifests/latest") {
                format!(r#"{{"config":{{"digest":"{cfg_digest}"}},"layers":[]}}"#)
            } else {
                cfg_body.clone()
            }
        })
        .await;

        let (got_rev, got_url, got_ts) = res.expect("single-platform manifest should succeed");
        assert_eq!(got_rev, rev.to_ascii_lowercase());
        assert_eq!(
            got_url,
            format!(
                "https://github.com/Silo-Server/silo-server/commit/{}",
                rev.to_ascii_lowercase()
            )
        );
        assert_eq!(got_ts, "2026-12-06T04:00:00Z");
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
}
