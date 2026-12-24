//! The one request that counts as using AetherFlow.
//!
//! The dashboard sends it after real input and when a page opens. Everything
//! else, including the refresh timer of an open tab, leaves the last-used time
//! alone. See `af_db::SESSION_IDLE_LIMIT` for the rule.
use super::revocation::resolve_current_session_jti;
use super::tokens::{api_error, blocking_response, AuthUser, SessionAuthTime};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;

pub async fn record_session_activity(req: Request) -> Response {
    // Only a session's own unexpired access token carries `SessionAuthTime`.
    // Plugin tokens and linked servers never do.
    let (Some(user), Some(SessionAuthTime(signed_in))) = (
        req.extensions().get::<AuthUser>().cloned(),
        req.extensions().get::<SessionAuthTime>().copied(),
    ) else {
        return api_error(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    };
    blocking_response(move || {
        let Ok(conn) = af_db::get_conn() else {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Database unavailable",
            );
        };
        // Another tab may have just rotated this token. Rotations hold the same
        // single writer connection, so the successor cannot change again here.
        let jti = resolve_current_session_jti(&user.jti);
        let now = Utc::now().timestamp();
        match af_db::record_session_use(&conn, &jti, user.user_id, signed_in, now) {
            Ok(true) => StatusCode::NO_CONTENT.into_response(),
            Ok(false) => api_error(
                StatusCode::UNAUTHORIZED,
                "SESSION_EXPIRED",
                "Session has expired",
            ),
            Err(_) => api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Failed to record session activity",
            ),
        }
    })
    .await
}
