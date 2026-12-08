use super::bandwidth::{
    apply_deluge_bandwidth_to_url, apply_qbittorrent_bandwidth_inner,
    apply_transmission_bandwidth_to_url,
};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;

#[tokio::test]
async fn transmission_409_session_id_handshake_and_qbittorrent_webui_succeed() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    // 1. Transmission 409 Conflict -> X-Transmission-Session-Id retry with Basic Auth
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_clone = Arc::clone(&attempts);
    let expected_auth = format!("Basic {}", STANDARD.encode("af-admin:secret-pass"));
    let expected_auth_clone = expected_auth.clone();
    let tr_app = axum::Router::new().route(
        "/transmission/rpc",
        axum::routing::post(
            move |headers: axum::http::HeaderMap,
                  axum::Json(body): axum::Json<serde_json::Value>| {
                let attempts_clone = Arc::clone(&attempts_clone);
                let expected_auth_clone = expected_auth_clone.clone();
                async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != expected_auth_clone {
                        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                    }
                    let n = attempts_clone.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let mut resp = (StatusCode::CONFLICT, "conflict").into_response();
                        resp.headers_mut().insert(
                            "X-Transmission-Session-Id",
                            axum::http::HeaderValue::from_static("tr-sess-999"),
                        );
                        return resp;
                    }
                    assert_eq!(
                        headers
                            .get("X-Transmission-Session-Id")
                            .and_then(|v| v.to_str().ok()),
                        Some("tr-sess-999")
                    );
                    assert_eq!(body["method"], "session-set");
                    assert_eq!(body["arguments"]["alt-speed-up"], 2500);
                    assert_eq!(body["arguments"]["alt-speed-down"], 5000);
                    assert_eq!(body["arguments"]["alt-speed-enabled"], true);
                    axum::Json(serde_json::json!({ "result": "success" })).into_response()
                }
            },
        ),
    );
    let tr_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tr_url = format!(
        "http://{}/transmission/rpc",
        tr_listener.local_addr().unwrap()
    );
    let tr_server = tokio::spawn(async move {
        let _ = axum::serve(tr_listener, tr_app).await;
    });

    let creds = ("af-admin".to_string(), "secret-pass".to_string());
    let tr_res = apply_transmission_bandwidth_to_url(&tr_url, 2500, 5000, Some(&creds))
        .await
        .expect("Transmission 409 handshake must succeed");
    assert!(tr_res.contains("success"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    tr_server.abort();

    // 2. qBittorrent WebUI login + setDownloadLimit + setUploadLimit
    let (qbit_tx, mut qbit_rx) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
    let tx1 = qbit_tx.clone();
    let tx2 = qbit_tx.clone();
    let tx3 = qbit_tx;
    let qbit_app = axum::Router::new()
        .route(
            "/api/v2/auth/login",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                let tx1 = tx1.clone();
                async move {
                    assert!(headers.contains_key(header::ORIGIN));
                    assert!(headers.contains_key(header::REFERER));
                    let _ = tx1.send(("login".into(), body));
                    let mut resp = "Ok.".into_response();
                    resp.headers_mut().insert(
                        header::SET_COOKIE,
                        axum::http::HeaderValue::from_static("SID=qbit-cookie; Path=/"),
                    );
                    resp
                }
            }),
        )
        .route(
            "/api/v2/transfer/downloadLimit",
            axum::routing::get(|| async { "1048576" }),
        )
        .route(
            "/api/v2/transfer/uploadLimit",
            axum::routing::get(|| async { "524288" }),
        )
        .route(
            "/api/v2/transfer/setDownloadLimit",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                let tx2 = tx2.clone();
                async move {
                    assert!(headers.contains_key(header::ORIGIN));
                    assert!(headers.contains_key(header::REFERER));
                    assert!(headers
                        .get(header::COOKIE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .contains("SID=qbit-cookie"));
                    let _ = tx2.send(("down".into(), body));
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/api/v2/transfer/setUploadLimit",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                let tx3 = tx3.clone();
                async move {
                    assert!(headers.contains_key(header::ORIGIN));
                    assert!(headers.contains_key(header::REFERER));
                    assert!(headers
                        .get(header::COOKIE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .contains("SID=qbit-cookie"));
                    let _ = tx3.send(("up".into(), body));
                    StatusCode::OK
                }
            }),
        );
    let qbit_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qbit_url = format!("http://{}", qbit_listener.local_addr().unwrap());
    let qbit_server = tokio::spawn(async move {
        let _ = axum::serve(qbit_listener, qbit_app).await;
    });

    apply_qbittorrent_bandwidth_inner(&qbit_url, 1000, 2000, Some(&creds))
        .await
        .expect("qBittorrent bandwidth apply must succeed");
    assert_eq!(qbit_rx.recv().await.unwrap().0, "login");
    assert_eq!(
        qbit_rx.recv().await.unwrap(),
        ("down".into(), format!("limit={}", 2000 * 1024))
    );
    assert_eq!(
        qbit_rx.recv().await.unwrap(),
        ("up".into(), format!("limit={}", 1000 * 1024))
    );
    qbit_server.abort();
}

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
