use super::bandwidth::{
    apply_deluge_bandwidth_to_url, apply_qbittorrent_bandwidth_inner, parse_ai_recommendation,
    plan_limits, AdvisorInputs, TorrentRpcApplyError,
};
use crate::metrics_rollup::Throughput;
use af_services::network_usage::AppRate;
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;

async fn error_body(error: TorrentRpcApplyError) -> serde_json::Value {
    let body = axum::body::to_bytes(error.into_response().into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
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
    let body = error_body(err).await;
    assert_eq!(body["code"], "BAD_GATEWAY");
    assert_eq!(body["rollback_verified"], true);
    assert!(body["message"]
        .as_str()
        .is_some_and(|message| message.starts_with("qBittorrent rejected setUploadLimit")));
    assert_eq!(rx.recv().await.unwrap(), format!("limit={}", 2000 * 1024));
    assert_eq!(rx.recv().await.unwrap(), "limit=409600");
    qb_srv.abort();
}

const MIB: f64 = 1024.0 * 1024.0;

fn host(peak: f64, latest: f64) -> Option<Throughput> {
    Some(Throughput {
        peak_rx: peak,
        peak_tx: peak,
        latest_rx: latest,
        latest_tx: latest,
    })
}

#[test]
fn a_stream_reserves_its_bitrate_in_upload_only() {
    let idle = plan_limits(&AdvisorInputs::default());
    let streaming = plan_limits(&AdvisorInputs {
        active_streams: 1,
        stream_mbps: 20.0,
        ..Default::default()
    });
    assert_eq!(streaming.0, idle.0);
    // 20 Mbit/s plus 20% headroom is 24 Mbit/s, or 2,929.7 KiB/s.
    assert_eq!(streaming.1.reserved.round(), 2_930.0);
    assert_eq!((idle.1.limit - streaming.1.limit).round(), 2_930.0);

    // A paused stream reports no bitrate but keeps the 6 Mbit/s minimum.
    let paused = plan_limits(&AdvisorInputs {
        active_streams: 1,
        ..Default::default()
    });
    assert_eq!(paused.1.reserved.round(), 732.0);
}

#[test]
fn capacity_follows_measurements_and_never_exceeds_the_link() {
    let (down, up) = plan_limits(&AdvisorInputs::default());
    assert_eq!((down.capacity, down.basis), (102_400.0, "default"));
    assert_eq!((up.capacity, up.basis), (51_200.0, "default"));

    let fast = AdvisorInputs {
        host: host(400.0 * MIB, 0.0),
        ..Default::default()
    };
    let (down, up) = plan_limits(&fast);
    assert_eq!((down.capacity, down.basis), (409_600.0, "30-day peak"));
    assert_eq!((up.capacity, up.basis), (409_600.0, "30-day peak"));

    let slow = AdvisorInputs {
        link_mbps: Some(10),
        ..fast
    };
    let (down, up) = plan_limits(&slow);
    for plan in [down, up] {
        assert_eq!((plan.capacity.round(), plan.basis), (1_221.0, "link speed"));
        assert!(plan.limit <= plan.capacity && plan.minimum < plan.capacity);
    }
}

#[test]
fn other_apps_are_reserved_only_when_the_torrent_share_is_known() {
    let mut inputs = AdvisorInputs {
        host: host(0.0, 30.0 * MIB),
        torrents: Some(AppRate {
            rx_bytes_per_sec: 25.0 * MIB,
            tx_bytes_per_sec: 40.0 * MIB,
        }),
        ..Default::default()
    };
    let (down, up) = plan_limits(&inputs);
    assert_eq!(down.reserved, 5.0 * 1024.0);
    assert_eq!(up.reserved, 0.0);

    inputs.torrents = None;
    let (down, up) = plan_limits(&inputs);
    assert_eq!((down.reserved, up.reserved), (0.0, 0.0));
}

#[test]
fn heavy_load_lowers_limits_but_never_to_unlimited() {
    let busy = plan_limits(&AdvisorInputs {
        cpu_pct: 95.0,
        active_streams: 40,
        stream_mbps: 900.0,
        ..Default::default()
    });
    assert_eq!(busy.0.limit, 102_400.0 * 0.45);
    assert_eq!(busy.1.limit, 5_120.0);
}

#[test]
fn an_ai_recommendation_is_used_only_in_the_shape_the_dashboard_reads() {
    let (down, up) = plan_limits(&AdvisorInputs::default());
    let parse = |answer: &str| {
        parse_ai_recommendation(answer, &down, &up)
            .map(|recommendation| serde_json::to_value(recommendation).unwrap())
    };
    assert_eq!(
        parse(
            "```json\n{\"recommended_upload_kbps\": 20000, \"recommended_download_kbps\": 40000, \
             \"reasoning\": \"Room for streams\", \"confidence\": 0.7, \"swarm_health\": \"healthy\", \
             \"suggestions\": [\"Limit seeding\"], \"thoughts\": \"internal\"}\n```"
        ),
        Ok(serde_json::json!({
            "recommended_upload_kbps": 20000,
            "recommended_download_kbps": 40000,
            "reasoning": "Room for streams",
            "confidence": 0.7,
            "swarm_health": "healthy",
            "suggestions": ["Limit seeding"],
        }))
    );
    for rejected in [
        // Not the promised shape: the calculated plan is used instead.
        r#"{"upload": 20000, "download": 40000}"#,
        r#"{"recommended_upload_kbps": 20000, "recommended_download_kbps": 40000, "suggestions": "none"}"#,
        r#"{"recommended_upload_kbps": 20000, "recommended_download_kbps": 40000, "confidence": "high"}"#,
        "no idea",
        // Zero means unlimited, and the other is far above the line speed.
        r#"{"recommended_upload_kbps": 0, "recommended_download_kbps": 40000}"#,
        r#"{"recommended_upload_kbps": 20000, "recommended_download_kbps": 99999999}"#,
    ] {
        assert!(parse(rejected).is_err(), "{rejected}");
    }
}
