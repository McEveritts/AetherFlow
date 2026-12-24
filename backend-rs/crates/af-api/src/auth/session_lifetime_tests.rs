//! The sign-in rule: 7 days after the last use, never past 30 days after sign-in.
use super::activity::record_session_activity;
use super::middleware::{auth_middleware, csrf_middleware};
use super::revocation::{ROTATED_SESSION_SUCCESSOR, ROTATED_TOKEN_GRACE};
use super::sessions::{logout, refresh_session};
use super::tokens::{
    create_standard_jwt, decode_session_claims, jwt_secret_bytes, SESSION_COOKIE_MAX_AGE,
};
use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::{routing::post, Router};
use jsonwebtoken::{encode, EncodingKey, Header};
use rusqlite::params;
use tower::ServiceExt;

const MINUTE: i64 = 60;
const DAY: i64 = 86_400;
const USER: i64 = 707;
const ACTIVITY_PATH: &str = "/api/v1/auth/sessions/activity";

/// One browser signed in to AetherFlow, holding only its session cookie.
#[derive(Clone)]
struct Browser(String);

impl Browser {
    fn sign_in() -> Self {
        ensure_shared_test_db();
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO users (id, username, role) VALUES (?1, 'idle-limit', 'user')",
            [USER],
        )
        .unwrap();
        drop(conn);
        Self(create_standard_jwt(USER, &user_agent()).unwrap().0)
    }

    fn jti(&self) -> String {
        decode_session_claims(&self.0, true).unwrap().jti
    }

    /// Makes everything the server and this browser remember older by `seconds`.
    fn wait(&mut self, seconds: i64) {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "UPDATE active_sessions SET last_active = datetime(unixepoch(last_active) - ?1, 'unixepoch'), \
             expires_at = datetime(unixepoch(expires_at) - ?1, 'unixepoch')",
            [seconds],
        )
        .unwrap();
        conn.execute(
            "UPDATE revoked_tokens SET expires_at = datetime(unixepoch(expires_at) - ?1, 'unixepoch')",
            [seconds],
        )
        .unwrap();
        self.age(seconds);
    }

    fn age(&mut self, seconds: i64) {
        let mut claims = decode_session_claims(&self.0, true).unwrap();
        claims.iat -= seconds;
        claims.auth_time -= seconds;
        claims.exp -= seconds;
        let key = EncodingKey::from_secret(&jwt_secret_bytes());
        self.0 = encode(&Header::default(), &claims, &key).unwrap();
    }

    /// What the page does every 10 minutes, and when its access token has expired.
    async fn refresh(&mut self) -> StatusCode {
        let mut headers = user_agent();
        let cookie = format!("aetherflow_session={}", self.0);
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        let response = refresh_session(headers).await;
        let status = response.status();
        if status == StatusCode::OK {
            let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
            assert!(cookie.contains(&format!("Max-Age={SESSION_COOKIE_MAX_AGE}")));
            let (_, value) = cookie.split_once('=').unwrap();
            self.0 = value.split(';').next().unwrap().to_string();
        }
        status
    }

    async fn post(&self, path: &str, csrf_header: &str) -> StatusCode {
        let app = Router::new()
            .route(ACTIVITY_PATH, post(record_session_activity))
            .route("/api/v1/auth/logout", post(logout))
            .layer(axum::middleware::from_fn(csrf_middleware))
            .layer(axum::middleware::from_fn(auth_middleware));
        let request = Request::post(path)
            .header(header::USER_AGENT, "idle-limit-browser")
            .header(
                header::COOKIE,
                format!("aetherflow_session={}; csrf_token=csrf", self.0),
            )
            .header("X-CSRF-Token", csrf_header)
            .body(Body::empty())
            .unwrap();
        app.oneshot(request).await.unwrap().status()
    }

    /// What the page does after a click, key press or scroll.
    async fn use_it(&self) -> StatusCode {
        self.post(ACTIVITY_PATH, "csrf").await
    }
}

fn user_agent() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("idle-limit-browser"),
    );
    headers
}

fn last_used(jti: &str) -> Option<i64> {
    af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT unixepoch(last_active) FROM active_sessions WHERE jti = ?1",
            [jti],
            |row| row.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn an_untouched_open_tab_signs_out_after_seven_days() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    let mut tab = Browser::sign_in();
    let signed_in = last_used(&tab.jti()).unwrap();
    for day in 1..=6 {
        tab.wait(DAY);
        assert_eq!(tab.refresh().await, StatusCode::OK);
        assert_eq!(last_used(&tab.jti()), Some(signed_in - day * DAY));
    }
    tab.wait(DAY - MINUTE);
    assert_eq!(tab.refresh().await, StatusCode::OK);
    // The access token must not outlive the session it belongs to.
    let claims = decode_session_claims(&tab.0, true).unwrap();
    assert!(claims.exp - claims.iat <= MINUTE);

    tab.wait(MINUTE);
    assert_eq!(tab.use_it().await, StatusCode::UNAUTHORIZED);
    assert_eq!(tab.refresh().await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_browser_closed_for_less_than_seven_days_stays_signed_in_until_day_thirty() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    let mut browser = Browser::sign_in();
    for _ in 0..4 {
        browser.wait(7 * DAY - MINUTE);
        assert_eq!(browser.refresh().await, StatusCode::OK);
        assert_eq!(browser.use_it().await, StatusCode::NO_CONTENT);
    }
    // Day 28. Still used, but the next limit is 30 days after signing in.
    browser.wait(2 * DAY);
    assert_eq!(browser.refresh().await, StatusCode::OK);
    assert_eq!(browser.use_it().await, StatusCode::NO_CONTENT);
    browser.wait(4 * MINUTE);
    assert_eq!(browser.use_it().await, StatusCode::UNAUTHORIZED);
    assert_eq!(browser.refresh().await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_replayed_token_ends_the_session_late_in_the_window_and_after_a_restart() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    let mut stolen = Browser::sign_in();
    let mut owner = stolen.clone();
    assert_eq!(owner.refresh().await, StatusCode::OK);
    ROTATED_TOKEN_GRACE.lock().unwrap().clear();
    ROTATED_SESSION_SUCCESSOR.lock().unwrap().clear();

    owner.wait(7 * DAY - MINUTE);
    stolen.age(7 * DAY - MINUTE);
    assert_eq!(stolen.refresh().await, StatusCode::UNAUTHORIZED);
    assert_eq!(owner.refresh().await, StatusCode::UNAUTHORIZED);

    // Signing out is just as final, also long after the access token expired.
    let mut browser = Browser::sign_in();
    browser.wait(6 * DAY);
    assert_eq!(
        browser.post("/api/v1/auth/logout", "csrf").await,
        StatusCode::OK
    );
    assert_eq!(browser.refresh().await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn use_reaches_the_rotated_session_and_only_moves_forward() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    let mut tab = Browser::sign_in();
    tab.wait(5 * MINUTE);
    let before = last_used(&tab.jti()).unwrap();
    // A second tab rotates the shared session while this one reports use.
    let mut other = tab.clone();
    assert_eq!(other.refresh().await, StatusCode::OK);
    assert_eq!(tab.use_it().await, StatusCode::NO_CONTENT);
    let after = last_used(&other.jti()).unwrap();
    assert!(after >= before + 5 * MINUTE);

    let store = |value: &str| {
        af_db::get_conn()
            .unwrap()
            .execute(
                "UPDATE active_sessions SET last_active = ?1 WHERE jti = ?2",
                params![value, other.jti()],
            )
            .unwrap()
    };
    let ahead = chrono::DateTime::from_timestamp(after + 30, 0).unwrap();
    store(&ahead.format("%Y-%m-%d %H:%M:%S").to_string());
    assert_eq!(other.use_it().await, StatusCode::NO_CONTENT);
    assert_eq!(last_used(&other.jti()), Some(after + 30));

    // A time that cannot be trusted counts as no use since signing in.
    for unusable in ["", "garbage", "2999-01-01 00:00:00"] {
        store(unusable);
        let mut late = other.clone();
        late.age(8 * DAY);
        assert_eq!(late.refresh().await, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn only_a_live_dashboard_request_counts_as_use() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    let mut tab = Browser::sign_in();
    tab.wait(5 * MINUTE);
    let before = last_used(&tab.jti());
    assert_eq!(tab.post(ACTIVITY_PATH, "").await, StatusCode::FORBIDDEN);
    assert!(crate::plugins::is_route_default_denied(ACTIVITY_PATH));
    let mut expired = tab.clone();
    expired.age(15 * MINUTE);
    assert_eq!(expired.use_it().await, StatusCode::UNAUTHORIZED);
    assert_eq!(last_used(&tab.jti()), before);
}
