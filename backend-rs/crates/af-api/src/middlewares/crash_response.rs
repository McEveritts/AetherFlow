use crate::auth::api_error;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use futures::FutureExt as _;
use std::panic::AssertUnwindSafe;

/// Answers 500 when a handler or an inner middleware panics. Without it the client only sees a
/// dropped connection.
///
/// The panic hook has already printed the message and the source line. The path is not logged,
/// because share links and similar addresses carry secrets in it.
pub async fn crash_response_middleware(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    match AssertUnwindSafe(next.run(req)).catch_unwind().await {
        Ok(response) => response,
        Err(_) => {
            tracing::error!(%method, "a request handler crashed; answered with status 500");
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "The server hit an unexpected error while handling this request",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt as _;

    async fn status(app: &Router, uri: &str) -> (StatusCode, String) {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn a_crash_in_a_handler_or_middleware_is_a_500_and_the_router_keeps_working() {
        async fn crash() -> &'static str {
            tokio::task::yield_now().await;
            panic!("secret detail")
        }
        async fn crash_on_request(req: Request, next: Next) -> Response {
            assert_ne!(req.uri().path(), "/middleware", "secret detail");
            next.run(req).await
        }
        let app = Router::new()
            .route("/handler", get(crash))
            .route("/ok", get(|| async { "fine" }))
            .layer(axum::middleware::from_fn(crash_on_request))
            .layer(axum::middleware::from_fn(crash_response_middleware));

        for uri in ["/handler", "/middleware"] {
            let (code, body) = status(&app, uri).await;
            assert_eq!(code, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
            assert!(body.contains("INTERNAL_ERROR"), "{body}");
            assert!(!body.contains("secret detail"), "{body}");
        }
        assert_eq!(status(&app, "/ok").await, (StatusCode::OK, "fine".into()));
    }
}
