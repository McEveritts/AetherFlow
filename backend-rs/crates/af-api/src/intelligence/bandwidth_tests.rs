use super::bandwidth::{apply_deluge_bandwidth_to_url, apply_qbittorrent_bandwidth_inner};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;

#[tokio::test]
async fn bandwidth_apply_validates_deluge_transmission_jsonrpc_and_compensates_qbit() {
    // Deluge: result=false on auth.login must fail; result=true + error=null succeeds
    let deluge_bad = axum::Router::new().route(
        "/json",
        axum::routing::post(|| async {
            axum::Json(serde_json::json!({"result": false, "error": null, "id": 1}))
        }),
    );
    let dl_bad_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dl_bad_url = format!("http://{}/json", dl_bad_listener.local_addr().unwrap());
    let dl_bad_srv = tokio::spawn(async move {
        let _ = axum::serve(dl_bad_listener, deluge_bad).await;
    });
    assert!(
        apply_deluge_bandwidth_to_url(&dl_bad_url, 500, 1000, Some("wrong"))
            .await
            .is_err()
    );
    dl_bad_srv.abort();

    let deluge_ok = axum::Router::new().route(
        "/json",
        axum::routing::post(
            |axum::Json(body): axum::Json<serde_json::Value>| async move {
                if body["method"] == "auth.login" {
                    let mut resp =
                        axum::Json(serde_json::json!({"result": true, "error": null, "id": 1}))
                            .into_response();
                    resp.headers_mut().insert(
                        header::SET_COOKIE,
                        axum::http::HeaderValue::from_static("_session_id=deluge-ok; Path=/"),
                    );
                    resp
                } else {
                    axum::Json(serde_json::json!({"result": null, "error": null, "id": 2}))
                        .into_response()
                }
            },
        ),
    );
    let dl_ok_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dl_ok_url = format!("http://{}/json", dl_ok_listener.local_addr().unwrap());
    let dl_ok_srv = tokio::spawn(async move {
        let _ = axum::serve(dl_ok_listener, deluge_ok).await;
    });
    assert!(
        apply_deluge_bandwidth_to_url(&dl_ok_url, 500, 1000, Some("secret"))
            .await
            .is_ok()
    );
    dl_ok_srv.abort();

    // qBittorrent: setUploadLimit failure rolls back setDownloadLimit to prior value, verifies read-back, and marks mutated=true
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let tx_down = tx.clone();
    let live_down = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(409_600));
    let live_down_get = std::sync::Arc::clone(&live_down);
    let live_down_set = std::sync::Arc::clone(&live_down);
    let qbit_partial = axum::Router::new()
        .route(
            "/api/v2/transfer/downloadLimit",
            axum::routing::get(move || {
                let live_down_get = std::sync::Arc::clone(&live_down_get);
                async move {
                    live_down_get
                        .load(std::sync::atomic::Ordering::SeqCst)
                        .to_string()
                }
            }),
        )
        .route(
            "/api/v2/transfer/uploadLimit",
            axum::routing::get(|| async { "204800" }),
        )
        .route(
            "/api/v2/transfer/setDownloadLimit",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                let tx_down = tx_down.clone();
                let live_down_set = std::sync::Arc::clone(&live_down_set);
                async move {
                    assert!(headers.contains_key(header::ORIGIN));
                    assert!(headers.contains_key(header::REFERER));
                    if let Some(v) = body
                        .strip_prefix("limit=")
                        .and_then(|s| s.parse::<i64>().ok())
                    {
                        live_down_set.store(v, std::sync::atomic::Ordering::SeqCst);
                    }
                    let _ = tx_down.send(body);
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/api/v2/transfer/setUploadLimit",
            axum::routing::post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
    let qb_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qb_url = format!("http://{}", qb_listener.local_addr().unwrap());
    let qb_srv = tokio::spawn(async move {
        let _ = axum::serve(qb_listener, qbit_partial).await;
    });
    let err = apply_qbittorrent_bandwidth_inner(&qb_url, 1000, 2000, None)
        .await
        .expect_err("partial qBittorrent failure must error");
    assert!(err.mutated);
    assert!(!err.partial_apply);
    assert_eq!(err.rollback_verified, Some(true));
    assert_eq!(rx.recv().await.unwrap(), format!("limit={}", 2000 * 1024));
    assert_eq!(rx.recv().await.unwrap(), "limit=409600");
    qb_srv.abort();
}
