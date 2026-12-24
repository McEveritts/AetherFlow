use super::updater::{
    compute_rate_limit_retry_at, failed_update_check,
    validate_runner_self_update_initiation_payload, GitHubUpdateCache, GitHubUpdateError,
};
use axum::http::{HeaderMap, HeaderValue};
use chrono::{Duration, TimeZone, Utc};
use serde_json::json;

#[test]
fn a_failed_update_check_keeps_its_wire_format() {
    let answer = |status, retry_at, custom_message: Option<&str>| {
        let reason = GitHubUpdateError {
            status,
            retry_at,
            custom_message: custom_message.map(str::to_owned),
        };
        serde_json::to_value(failed_update_check("v4.0.0".into(), Some(reason))).unwrap()
    };
    let unknown = "Unknown (API Error or Rate Limited)";
    assert_eq!(
        answer(
            403,
            Some(Utc.timestamp_opt(1_800_000_000, 0).unwrap()),
            None
        ),
        json!({
            "updateAvailable": false, "currentVersion": "v4.0.0", "latestVersion": unknown,
            "message": "GitHub API rate limit reached; retry after 2027-01-15T08:00:00Z",
            "error": "github_rate_limited", "retryAt": "2027-01-15T08:00:00Z",
        })
    );
    assert_eq!(
        answer(502, None, None),
        json!({
            "updateAvailable": false, "currentVersion": "v4.0.0", "latestVersion": unknown,
            "message": "GitHub update API returned HTTP 502", "error": "update_check_failed",
        })
    );
    assert_eq!(
        serde_json::to_value(failed_update_check("v4.0.0".into(), None)).unwrap(),
        json!({
            "updateAvailable": false, "currentVersion": "v4.0.0", "latestVersion": unknown,
            "message": "Could not fetch latest updates.",
        })
    );
}

#[test]
fn update_launch_ack_accepts_only_consistent_terminal_receipts() {
    for success in [true, false] {
        let mut receipt = af_models::SelfUpdateJobStatus {
            status: if success { "succeeded" } else { "failed" }.into(),
            completed: true,
            success,
            job_unit: "aetherflow-self-update-deploy-stable-abcdef12.service".into(),
            error: if success { "" } else { "Fixture failure" }.into(),
            exit_code: Some(if success { 0 } else { 9 }),
        };
        let raw = serde_json::to_string(&receipt).unwrap();
        assert_eq!(
            validate_runner_self_update_initiation_payload(&raw)
                .unwrap()
                .0,
            receipt.job_unit
        );
        receipt.completed = false;
        assert!(validate_runner_self_update_initiation_payload(
            &serde_json::to_string(&receipt).unwrap()
        )
        .is_err());
    }
}

#[test]
fn test_github_update_cache_ttl_and_rate_limit_backoff() {
    let mut cache = GitHubUpdateCache::default();
    let now = Utc::now();
    let url_releases = "https://api.github.com/repos/McEveritts/AetherFlow/releases";
    let url_commits = "https://api.github.com/repos/McEveritts/AetherFlow/commits/experimental";

    cache.reset_if_token_changed("token-a");

    // 1. 200 OK response is cached for 5 minutes
    let ok_headers = HeaderMap::new();
    let res = cache.record_response(
        url_releases,
        200,
        &ok_headers,
        Ok(b"[{\"tag_name\":\"v3.2.7\"}]".to_vec()),
        now,
    );
    assert!(res.is_ok());

    let cached_4m = cache
        .get_cached(url_releases, now + Duration::minutes(4))
        .expect("cached at 4m");
    assert_eq!(cached_4m.unwrap(), b"[{\"tag_name\":\"v3.2.7\"}]".to_vec());

    assert!(
        cache
            .get_cached(url_releases, now + Duration::minutes(6))
            .is_none(),
        "cache entry must expire after 5 minutes"
    );

    // 2. Token change clears cache
    cache.reset_if_token_changed("token-b");
    assert!(cache.get_cached(url_releases, now).is_none());

    // 3. HTTP 403 with X-RateLimit-Remaining: 0 and X-RateLimit-Reset sets global rate-limit backoff
    let mut rl_headers = HeaderMap::new();
    rl_headers.insert("X-RateLimit-Remaining", HeaderValue::from_static("0"));
    let reset_ts = (now + Duration::minutes(10)).timestamp();
    rl_headers.insert(
        "X-RateLimit-Reset",
        HeaderValue::from_str(&reset_ts.to_string()).unwrap(),
    );

    let err = cache
        .record_response(url_releases, 403, &rl_headers, Ok(Vec::new()), now)
        .unwrap_err();
    assert!(err.is_rate_limited());
    assert_eq!(err.retry_at.unwrap().timestamp(), reset_ts);
    assert!(err
        .to_string()
        .starts_with("GitHub API rate limit reached; retry after "));

    // Subsequent requests to ANY GitHub update URL are short-circuited while rate-limited
    let blocked_other_url = cache
        .get_cached(url_commits, now + Duration::minutes(2))
        .expect("rate limit applies across URLs")
        .unwrap_err();
    assert!(blocked_other_url.is_rate_limited());
    assert_eq!(blocked_other_url.retry_at.unwrap().timestamp(), reset_ts);

    // After reset_ts, cache allows requests again
    assert!(cache
        .get_cached(url_commits, now + Duration::minutes(11))
        .is_none());

    // 4. HTTP 429 with Retry-After seconds
    let mut retry_headers = HeaderMap::new();
    retry_headers.insert("Retry-After", HeaderValue::from_static("180"));
    let retry_at_429 = compute_rate_limit_retry_at(429, &retry_headers, now).unwrap();
    assert_eq!(retry_at_429, now + Duration::seconds(180));
}
