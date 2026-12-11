//! Proactive GitHub API quota tracking and admin forced-refresh budgeting.
//!
//! GitHub allows 60 unauthenticated REST API requests per hour per IP (and
//! 5,000/hour with `AF_GITHUB_TOKEN` / `GITHUB_TOKEN`). Admin-initiated
//! "Check for updates" runs bypass the 15-minute background release cache
//! whenever an observation is older than 60 seconds, so repeated clicks could
//! exhaust the shared host quota and starve the background watcher or package
//! installs.
//!
//! This module protects that shared quota in three layers:
//! 1. **Header observation:** every trusted GitHub API response (including 304
//!    and 403) updates a per-origin, per-resource snapshot from
//!    `x-ratelimit-{limit,remaining,reset,resource}`.
//! 2. **Proactive exhaustion guard:** for any caller (background, lifecycle, or
//!    admin), if the latest snapshot shows `remaining == 0` with a future
//!    reset, requests are skipped immediately so the caller falls back cleanly
//!    instead of burning guaranteed 403s.
//! 3. **Admin forced-refresh budget:** cache lookups that only become network
//!    calls because of the 60-second admin scope (age in `(60s, 15m]`) are
//!    denied — returning the cached observation without error — when backoff is
//!    active, when `remaining` is at or below a reserve kept for background
//!    checks and installs, or (for unauthenticated / unknown-limit origins)
//!    when a per-origin continuous token bucket is empty.

use super::*;

/// Minimum number of GitHub API requests reserved for background checks and
/// package installs/updates.
pub(in crate::workers) const ADMIN_FORCED_REFRESH_RESERVE_MIN: u32 = 10;

/// Upper bound on the reserve so high authenticated limits (e.g. 5,000/hr)
/// keep a sensible margin without locking away a huge share of the quota.
pub(in crate::workers) const ADMIN_FORCED_REFRESH_RESERVE_MAX: u32 = 100;

/// Fraction denominator for the reserve: `max(10, limit / 5)`, capped at
/// [`ADMIN_FORCED_REFRESH_RESERVE_MAX`] (12 of 60 unauthenticated; 100 of 5,000).
pub(in crate::workers) const ADMIN_FORCED_REFRESH_RESERVE_DIVISOR: u32 = 5;

/// Process-wide token-bucket capacity per GitHub API base for unauthenticated
/// (or unknown-limit) admin forced refreshes.
pub(in crate::workers) const ADMIN_TOKEN_BUCKET_CAPACITY: f64 = 20.0;

/// Continuous refill rate (tokens per hour) for the admin forced-refresh
/// token bucket (1 token every 3 minutes).
pub(in crate::workers) const ADMIN_TOKEN_BUCKET_REFILL_PER_HOUR: f64 = 20.0;

/// Observed `x-ratelimit-limit` threshold at or above which the origin is
/// treated as authenticated and governed by rate-limit headers alone (no token
/// bucket).
pub(in crate::workers) const AUTHENTICATED_RATE_LIMIT_THRESHOLD: u32 = 1000;

/// Upper bound when converting `x-ratelimit-reset` epoch seconds to a monotonic
/// [`Instant`]. GitHub's primary rate-limit window is one hour, so a reset further
/// out than that only reflects host clock skew; capping it here (matching the
/// 3600 s clamp in `check_github_rate_limit_response`) keeps a slow host clock
/// from blocking update checks for longer than one window.
const MAX_RESET_HORIZON_SECS: i64 = 3600;

/// Default GitHub REST rate-limit resource when `x-ratelimit-resource` is absent.
pub(in crate::workers) const DEFAULT_GITHUB_RATE_LIMIT_RESOURCE: &str = "core";

/// Latest quota state observed from GitHub API response headers for a given
/// `(api_base, resource)` pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRateLimitSnapshot {
    pub limit: Option<u32>,
    pub remaining: Option<u32>,
    pub reset_at: Option<Instant>,
    pub resource: String,
    pub observed_at: Instant,
}

/// Reason an admin forced refresh (cache age in `(60s, 15m]`) was throttled
/// back to the cached observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminForcedRefreshDenial {
    RateLimitBackoff,
    QuotaReserve { remaining: u32, reserve: u32 },
    TokenBucketEmpty,
}

impl AdminForcedRefreshDenial {
    pub fn reason_label(self) -> &'static str {
        match self {
            Self::RateLimitBackoff => "rate_limit_backoff",
            Self::QuotaReserve { .. } => "quota_reserve",
            Self::TokenBucketEmpty => "token_bucket_empty",
        }
    }
}

#[derive(Debug, Clone)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(now: Instant) -> Self {
        Self {
            tokens: ADMIN_TOKEN_BUCKET_CAPACITY,
            last_refill: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_refill);
        if !elapsed.is_zero() {
            let added = elapsed.as_secs_f64() * (ADMIN_TOKEN_BUCKET_REFILL_PER_HOUR / 3600.0);
            self.tokens = (self.tokens + added).min(ADMIN_TOKEN_BUCKET_CAPACITY);
            self.last_refill = now;
        }
    }
}

#[derive(Debug, Default)]
struct GitHubBudgetState {
    /// Keyed by `(sanitized_api_base, normalized_resource)`.
    snapshots: HashMap<(String, String), GitHubRateLimitSnapshot>,
    /// Keyed by `sanitized_api_base`.
    buckets: HashMap<String, TokenBucket>,
}

static GITHUB_BUDGET_STATE: Lazy<Mutex<GitHubBudgetState>> =
    Lazy::new(|| Mutex::new(GitHubBudgetState::default()));

/// Computes the number of requests kept in reserve for background checks and
/// installs/updates for the given `x-ratelimit-limit`.
pub(in crate::workers) fn admin_forced_refresh_reserve(limit: Option<u32>) -> u32 {
    match limit {
        Some(limit) => (limit / ADMIN_FORCED_REFRESH_RESERVE_DIVISOR).clamp(
            ADMIN_FORCED_REFRESH_RESERVE_MIN,
            ADMIN_FORCED_REFRESH_RESERVE_MAX,
        ),
        None => ADMIN_FORCED_REFRESH_RESERVE_MIN,
    }
}

/// Records GitHub rate-limit headers from a response if `response_url` is a
/// trusted GitHub API URL for `github_api_base`.
pub(in crate::workers) fn record_github_rate_limit_headers(
    github_api_base: &str,
    response_url: &str,
    headers: &reqwest::header::HeaderMap,
) {
    record_github_rate_limit_headers_at(
        github_api_base,
        response_url,
        headers,
        Instant::now(),
        Utc::now().timestamp(),
    );
}

/// Deterministic inner implementation of [`record_github_rate_limit_headers`]
/// accepting explicit monotonic and wall-clock timestamps for testing.
pub(in crate::workers) fn record_github_rate_limit_headers_at(
    github_api_base: &str,
    response_url: &str,
    headers: &reqwest::header::HeaderMap,
    now: Instant,
    now_epoch: i64,
) {
    if !is_trusted_github_api_url(response_url, github_api_base) {
        return;
    }

    let limit = headers
        .get("x-ratelimit-limit")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok());
    let remaining = headers
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok());
    let reset_at = headers
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(|reset_epoch| {
            if reset_epoch > now_epoch {
                let delta = (reset_epoch - now_epoch).min(MAX_RESET_HORIZON_SECS) as u64;
                now + Duration::from_secs(delta)
            } else {
                now
            }
        });

    if limit.is_none() && remaining.is_none() && reset_at.is_none() {
        return;
    }

    let resource = headers
        .get("x-ratelimit-resource")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_RATE_LIMIT_RESOURCE.to_string());

    let origin = sanitize_api_base_for_source_key(github_api_base);
    if origin.is_empty() {
        return;
    }

    let snapshot = GitHubRateLimitSnapshot {
        limit,
        remaining,
        reset_at,
        resource: resource.clone(),
        observed_at: now,
    };

    if let Ok(mut state) = GITHUB_BUDGET_STATE.lock() {
        state.snapshots.insert((origin, resource), snapshot);
    }
}

fn matching_snapshots<'a>(
    snapshots: &'a HashMap<(String, String), GitHubRateLimitSnapshot>,
    origin: &str,
    resource: &str,
) -> Vec<&'a GitHubRateLimitSnapshot> {
    let req_res = resource.trim().to_ascii_lowercase();
    let mut matches = Vec::with_capacity(2);
    if !req_res.is_empty() {
        if let Some(snap) = snapshots.get(&(origin.to_string(), req_res.clone())) {
            matches.push(snap);
        }
    }
    if req_res != DEFAULT_GITHUB_RATE_LIMIT_RESOURCE {
        if let Some(snap) = snapshots.get(&(
            origin.to_string(),
            DEFAULT_GITHUB_RATE_LIMIT_RESOURCE.to_string(),
        )) {
            matches.push(snap);
        }
    }
    matches
}

/// Returns `true` when the latest quota snapshot for `github_api_base` and
/// `resource` (or `"core"`) shows `remaining == 0` with a reset timestamp still
/// in the future.
pub(in crate::workers) fn is_github_quota_exhausted(github_api_base: &str, resource: &str) -> bool {
    is_github_quota_exhausted_at(github_api_base, resource, Instant::now())
}

/// Deterministic inner implementation of [`is_github_quota_exhausted`].
pub(in crate::workers) fn is_github_quota_exhausted_at(
    github_api_base: &str,
    resource: &str,
    now: Instant,
) -> bool {
    let origin = sanitize_api_base_for_source_key(github_api_base);
    if origin.is_empty() {
        return false;
    }
    let Ok(state) = GITHUB_BUDGET_STATE.lock() else {
        return false;
    };
    matching_snapshots(&state.snapshots, &origin, resource)
        .into_iter()
        .any(|snap| snap.remaining == Some(0) && snap.reset_at.is_some_and(|reset| reset > now))
}

/// Checks whether an admin forced refresh (a cache lookup whose entry is older
/// than 60 s and younger than 15 min) may hit the GitHub REST API, and consumes
/// one token from the per-origin token bucket when allowed and applicable.
pub(in crate::workers) fn try_acquire_admin_forced_refresh(
    github_api_base: &str,
    resource: &str,
) -> Result<(), AdminForcedRefreshDenial> {
    try_acquire_admin_forced_refresh_at(github_api_base, resource, Instant::now())
}

/// Deterministic inner implementation of [`try_acquire_admin_forced_refresh`].
pub(in crate::workers) fn try_acquire_admin_forced_refresh_at(
    github_api_base: &str,
    resource: &str,
    now: Instant,
) -> Result<(), AdminForcedRefreshDenial> {
    // (a) Rate-limit backoff is active.
    if is_github_rate_limited_for_origin_at(github_api_base, resource, now) {
        return Err(AdminForcedRefreshDenial::RateLimitBackoff);
    }

    let origin = sanitize_api_base_for_source_key(github_api_base);
    if origin.is_empty() {
        return Ok(());
    }

    let Ok(mut state) = GITHUB_BUDGET_STATE.lock() else {
        return Ok(());
    };

    let snaps = matching_snapshots(&state.snapshots, &origin, resource);

    // (b) Known remaining is at or below the reserve, with reset in the future.
    for snap in &snaps {
        if let Some(remaining) = snap.remaining {
            if snap.reset_at.is_some_and(|reset| reset > now) {
                let reserve = admin_forced_refresh_reserve(snap.limit);
                if remaining <= reserve {
                    return Err(AdminForcedRefreshDenial::QuotaReserve { remaining, reserve });
                }
            }
        }
    }

    // (c) Process-wide continuous token bucket per API base, applied only when
    //     the last observed limit is below 1000 or unknown.
    let last_observed_limit = snaps
        .iter()
        .max_by_key(|snap| snap.observed_at)
        .and_then(|snap| snap.limit);
    let apply_bucket = last_observed_limit
        .map(|limit| limit < AUTHENTICATED_RATE_LIMIT_THRESHOLD)
        .unwrap_or(true);

    if apply_bucket {
        let bucket = state
            .buckets
            .entry(origin)
            .or_insert_with(|| TokenBucket::new(now));
        bucket.refill(now);
        if bucket.tokens < 1.0 {
            return Err(AdminForcedRefreshDenial::TokenBucketEmpty);
        }
        bucket.tokens -= 1.0;
    }

    Ok(())
}

/// Returns the latest recorded quota snapshot for `(github_api_base, resource)`.
#[cfg(test)]
pub(in crate::workers) fn get_github_rate_limit_snapshot(
    github_api_base: &str,
    resource: &str,
) -> Option<GitHubRateLimitSnapshot> {
    let origin = sanitize_api_base_for_source_key(github_api_base);
    let normalized = {
        let trimmed = resource.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            DEFAULT_GITHUB_RATE_LIMIT_RESOURCE.to_string()
        } else {
            trimmed
        }
    };
    GITHUB_BUDGET_STATE
        .lock()
        .ok()
        .and_then(|state| state.snapshots.get(&(origin, normalized)).cloned())
}

/// Resets all in-memory GitHub quota snapshots and token buckets (tests only).
#[cfg(test)]
#[allow(dead_code)]
pub(in crate::workers) fn clear_github_budget_state() {
    if let Ok(mut state) = GITHUB_BUDGET_STATE.lock() {
        state.snapshots.clear();
        state.buckets.clear();
    }
}

/// Removes quota snapshots and token bucket state for a single API origin (tests only).
#[cfg(test)]
pub(in crate::workers) fn clear_github_budget_for_origin(github_api_base: &str) {
    let origin = sanitize_api_base_for_source_key(github_api_base);
    if let Ok(mut state) = GITHUB_BUDGET_STATE.lock() {
        state.snapshots.retain(|(o, _), _| o != &origin);
        state.buckets.remove(&origin);
    }
}

/// Advances the per-origin token bucket by `elapsed` without sleeping or
/// subtracting from `Instant::now()` (tests only).
#[cfg(test)]
pub(in crate::workers) fn simulate_github_budget_refill(github_api_base: &str, elapsed: Duration) {
    let origin = sanitize_api_base_for_source_key(github_api_base);
    if let Ok(mut state) = GITHUB_BUDGET_STATE.lock() {
        if let Some(bucket) = state.buckets.get_mut(&origin) {
            let simulated_now = bucket.last_refill + elapsed;
            bucket.refill(simulated_now);
            bucket.last_refill = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    #[test]
    fn reserve_formula_matches_unauthenticated_and_capped_authenticated_limits() {
        assert_eq!(admin_forced_refresh_reserve(None), 10);
        assert_eq!(admin_forced_refresh_reserve(Some(30)), 10);
        assert_eq!(admin_forced_refresh_reserve(Some(60)), 12);
        assert_eq!(admin_forced_refresh_reserve(Some(250)), 50);
        assert_eq!(admin_forced_refresh_reserve(Some(500)), 100);
        assert_eq!(admin_forced_refresh_reserve(Some(5000)), 100);
    }

    #[test]
    fn skewed_reset_beyond_one_window_is_clamped_to_one_hour() {
        let origin = format!(
            "http://127.0.0.1:{}",
            40_000 + (std::process::id() % 10_000)
        );
        clear_github_budget_for_origin(&origin);

        let t0 = Instant::now();
        let now_epoch = 1_800_000_000i64;
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-limit", HeaderValue::from_static("60"));
        headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
        // A host clock three hours slow makes the reset look three hours away.
        headers.insert(
            "x-ratelimit-reset",
            HeaderValue::from_str(&(now_epoch + 3 * 3600).to_string()).unwrap(),
        );
        record_github_rate_limit_headers_at(
            &origin,
            &format!("{origin}/repos/a/b/releases"),
            &headers,
            t0,
            now_epoch,
        );

        assert!(is_github_quota_exhausted_at(
            &origin,
            "releases",
            t0 + Duration::from_secs(3599)
        ));
        assert!(!is_github_quota_exhausted_at(
            &origin,
            "releases",
            t0 + Duration::from_secs(3600)
        ));
        clear_github_budget_for_origin(&origin);
    }

    #[test]
    fn untrusted_urls_do_not_record_headers_and_token_bucket_refills_deterministically() {
        let origin = format!(
            "http://127.0.0.1:{}",
            50_000 + (std::process::id() % 10_000)
        );
        clear_github_budget_for_origin(&origin);

        let t0 = Instant::now();
        let now_epoch = 1_800_000_000i64;
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-limit", HeaderValue::from_static("60"));
        headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
        headers.insert(
            "x-ratelimit-reset",
            HeaderValue::from_str(&(now_epoch + 600).to_string()).unwrap(),
        );
        headers.insert("x-ratelimit-resource", HeaderValue::from_static("core"));

        // Untrusted third-party URL must be ignored.
        record_github_rate_limit_headers_at(
            &origin,
            "https://untrusted.example.com/repos/a/b/releases",
            &headers,
            t0,
            now_epoch,
        );
        assert!(get_github_rate_limit_snapshot(&origin, "core").is_none());
        assert!(!is_github_quota_exhausted_at(&origin, "releases", t0));

        // Exhaustion activates on trusted URL and automatically expires at reset.
        record_github_rate_limit_headers_at(
            &origin,
            &format!("{origin}/repos/a/b/releases"),
            &headers,
            t0,
            now_epoch,
        );
        assert!(is_github_quota_exhausted_at(&origin, "releases", t0));
        assert!(!is_github_quota_exhausted_at(
            &origin,
            "releases",
            t0 + Duration::from_secs(600)
        ));

        // Token bucket drains after 20 forced refreshes, denies at +179s, allows at +180s.
        clear_github_budget_for_origin(&origin);
        for _ in 0..20 {
            assert_eq!(
                try_acquire_admin_forced_refresh_at(&origin, "releases", t0),
                Ok(())
            );
        }
        assert_eq!(
            try_acquire_admin_forced_refresh_at(&origin, "releases", t0),
            Err(AdminForcedRefreshDenial::TokenBucketEmpty)
        );
        assert_eq!(
            try_acquire_admin_forced_refresh_at(&origin, "releases", t0 + Duration::from_secs(179)),
            Err(AdminForcedRefreshDenial::TokenBucketEmpty)
        );
        assert_eq!(
            try_acquire_admin_forced_refresh_at(&origin, "releases", t0 + Duration::from_secs(180)),
            Ok(())
        );

        clear_github_budget_for_origin(&origin);
    }

    #[tokio::test]
    async fn confirm_servarr_archive_records_headers_and_honors_exhausted_quota() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let reset_epoch = Utc::now().timestamp() + 600;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();

        let server = tokio::spawn(async move {
            let arch = match env::consts::ARCH {
                "x86_64" => "x64",
                "aarch64" => "arm64",
                "arm" => "arm",
                _ => "x64",
            };
            let asset_name = format!("Sonarr.main.4.0.1.linux-core-{arch}.tar.gz");
            let body = format!(
                r#"{{"tag_name":"v4.0.1","assets":[{{"name":"{asset_name}","browser_download_url":"https://github.com/Sonarr/Sonarr/releases/download/v4.0.1/{asset_name}"}}]}}"#
            );
            while let Ok((mut socket, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nx-ratelimit-limit: 60\r\nx-ratelimit-remaining: 0\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        let client = build_github_http_client();
        let url = super::super::upstream::confirm_servarr_archive(
            &client,
            &origin,
            "Sonarr/Sonarr",
            "4.0.1",
            "main",
        )
        .await
        .unwrap();
        assert!(url.ends_with("/releases/tag/v4.0.1"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let snap = get_github_rate_limit_snapshot(&origin, "core")
            .expect("confirm_servarr_archive must record GitHub rate-limit headers");
        assert_eq!(snap.limit, Some(60));
        assert_eq!(snap.remaining, Some(0));

        // Subsequent call must be skipped proactively because remaining == 0 with future reset.
        let err = super::super::upstream::confirm_servarr_archive(
            &client,
            &origin,
            "Sonarr/Sonarr",
            "4.0.1",
            "main",
        )
        .await
        .expect_err("exhausted quota must skip subsequent Servarr archive request");
        assert!(err.to_string().to_ascii_lowercase().contains("rate limit"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        clear_github_budget_for_origin(&origin);
        server.abort();
    }
}
