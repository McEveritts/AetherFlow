use super::*;
use axum::body::{to_bytes, Body};
use axum::http::Request;
use axum::routing::{get, post, put};
use axum::Router;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::net::UnixListener;
use tower::ServiceExt;

/// What `af-runner` answers to each action, with every field it sends.
fn runner_output(action: &str, request: &Value) -> Value {
    match action {
        "network_status" => {
            json!({"platform":"linux","runner_available":true,
            "checked_at":"2026-11-01T00:00:00Z","wireguard_available":true,"tailscale_available":true,
            "wireguard":{"installed":true,"state":"stopped","interface":"wg0","public_key":"public",
                "listen_port":"51820","address":["10.66.66.1/24"],"next_ip":"10.66.66.3/32",
                "peers":[runner_peer("saved","Phone")],"service_state":"inactive","config_available":true},
            "tailscale":{"installed":true,"state":"needs_login","backend_state":"NeedsLogin",
                "version":"1.78.1","magic_dns":true,"magic_dns_suffix":"tail1234.ts.net",
                "approved_routes":["10.0.0.0/8"],
                "self":{"id":"self","hostname":"server","dns_name":"server.tail1234.ts.net.",
                    "tailscale_ip":"100.64.0.1","tailscale_ips":["100.64.0.1"],"os":"linux",
                    "online":true,"exit_node":false,"exit_node_option":true,"rx_bytes":0,"tx_bytes":0,
                    "tags":["tag:server"],"connection":"direct","relay":"nyc",
                    "last_handshake":"","key_expiry":"2027-01-15T10:00:00Z","key_expired":false,
                    "active":true,"primary_routes":["10.0.0.0/8"],"last_seen":""},
                "peers":[{"id":"peer","hostname":"laptop","dns_name":"","tailscale_ip":"",
                    "tailscale_ips":[],"os":"","online":false,"exit_node":false,
                    "exit_node_option":false,"rx_bytes":1,"tx_bytes":2,"tags":[],
                    "connection":"relay","relay":"sfo",
                    "last_handshake":"2026-12-01T12:00:00Z","key_expiry":"","key_expired":false,
                    "active":false,"primary_routes":[],"last_seen":""}],
                "health":["Log in to connect"],"advertised_routes":["10.0.0.0/8"],
                "accept_routes":false,"advertise_exit_node":false,"exit_node":"",
                "exit_node_allow_lan_access":false,"route_approval":"managed_in_admin_console",
                "tailnet_name":null,"auth_url":"https://login.tailscale.com/a/network-api-test",
                "service_state":"active"}})
        }
        "wg_keygen" => {
            json!({"private_key":"one-time-synthetic-key","public_key":"synthetic-public"})
        }
        "wg_add_peer" | "wg_update_peer" => {
            json!({"message":"Peer saved","peer":runner_peer(
                request["public_key"].as_str().unwrap_or_default(),
                request["options"]["name"].as_str().unwrap_or_default(),
            )})
        }
        "wg_remove_peer" => json!({"message":"Peer saved","peer":null}),
        "tailscale_set_routes" => {
            json!({"message":"Routes saved",
                "routes":request["routes"].as_array().cloned().unwrap_or_default()})
        }
        "tailscale_connect" => {
            json!({"message":"Login required","backend_state":"NeedsLogin",
            "auth_url":"https://login.tailscale.com/a/network-api-test"})
        }
        "network_service" => json!({"message":"Saved","service_state":"active"}),
        "network_diagnostics" => {
            json!({"provider":request["subsystem"],"service_state":"active","logs":"line",
                "checks":[{"name":"Service","detail":"active","ok":true},
                    {"name":"UDP reachability","detail":"Allow the port"}]})
        }
        _ => json!({"message":"Saved"}),
    }
}

fn runner_peer(public_key: &str, name: &str) -> Value {
    json!({"name":name,"public_key":public_key,"persistent":true,"allowed_ips":"10.66.66.3/32",
        "endpoint":"","persistent_keepalive":25,"latest_handshake":"0","transfer_rx":"0",
        "transfer_tx":"0","active":false})
}

struct FakeRunner {
    path: PathBuf,
    previous: Option<std::ffi::OsString>,
    seen: Arc<StdMutex<Vec<Value>>>,
    /// The outputs the runner sent, before the API read them.
    sent: Arc<StdMutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}
impl FakeRunner {
    async fn new() -> Self {
        let base = std::env::var_os("TMPDIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let candidate = base.join(format!("af-network-api-{}.sock", uuid::Uuid::new_v4()));
        let path = if candidate.as_os_str().len() < 95 {
            candidate
        } else {
            let short_cand = base.join(format!(
                "af-sock-{}.sock",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            ));
            if short_cand.as_os_str().len() < 95 {
                short_cand
            } else {
                PathBuf::from(format!(
                    "/tmp/af-sock-{}.sock",
                    &uuid::Uuid::new_v4().simple().to_string()[..12]
                ))
            }
        };
        let listener = UnixListener::bind(&path).unwrap();
        let previous = std::env::var_os("AETHERFLOW_RUNNER_SOCK");
        std::env::set_var("AETHERFLOW_RUNNER_SOCK", &path);
        *STATUS.lock().await = None;
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let received = seen.clone();
        let sent = Arc::new(StdMutex::new(Vec::new()));
        let outputs = sent.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let received = received.clone();
                let outputs = outputs.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request: hyper::Request<Incoming>| {
                        let received = received.clone();
                        let outputs = outputs.clone();
                        async move {
                            assert_eq!(request.uri().path(), "/v1/network");
                            let bytes = request.into_body().collect().await.unwrap().to_bytes();
                            let request: Value = serde_json::from_slice(&bytes).unwrap();
                            received.lock().unwrap().push(request.clone());
                            let action = request["action"].as_str().unwrap();
                            let error = if request["options"]["name"] == "duplicate" {
                                Some("CONFLICT: Client address overlaps an existing peer")
                            } else {
                                None
                            };
                            let output = runner_output(action, &request);
                            outputs.lock().unwrap().push(output.clone());
                            let response = af_models::RunnerResponse {
                                success: error.is_none(),
                                output: if error.is_some() {
                                    String::new()
                                } else {
                                    output.to_string()
                                },
                                error: error.unwrap_or("").into(),
                            };
                            Ok::<_, Infallible>(hyper::Response::new(Full::new(Bytes::from(
                                serde_json::to_vec(&response).unwrap(),
                            ))))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self {
            path,
            previous,
            seen,
            sent,
            task,
        }
    }
}
impl Drop for FakeRunner {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(previous) = &self.previous {
            std::env::set_var("AETHERFLOW_RUNNER_SOCK", previous);
        } else {
            std::env::remove_var("AETHERFLOW_RUNNER_SOCK");
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn router() -> Router {
    Router::new()
        .route("/status", get(get_network_status))
        .route(
            "/wireguard/peers",
            post(add_wireguard_peer).get(get_wireguard_peers),
        )
        .route(
            "/wireguard/peers/:key",
            put(update_wireguard_peer).delete(remove_wireguard_peer),
        )
        .route("/wireguard/keygen", post(generate_wireguard_keys))
        .route(
            "/tailscale/routes",
            post(advertise_tailscale_routes).get(tailscale_routes),
        )
        .route("/tailscale/status", get(get_tailscale_status))
        .route("/tailscale/peers", get(get_tailscale_peers))
        .route("/tailscale/disconnect", post(tailscale_disconnect))
        .route("/tailscale/logout", post(tailscale_logout))
        .route("/diagnostics", get(network_diagnostics))
        .route("/tailscale/connect", post(tailscale_connect))
        .route("/tailscale/settings", post(tailscale_settings))
        .route("/:provider/service", post(network_service))
        .layer(Extension(AuthUser {
            user_id: 1,
            username: "network-test".into(),
            role: "admin".into(),
            jti: "test".into(),
            plugin_id: None,
            plugin_scopes: Vec::new(),
        }))
}

async fn call(router: Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value, String) {
    let response = router
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("Host", "localhost:8080")
                .header("Content-Type", "application/json")
                .body(if method == "GET" {
                    Body::empty()
                } else {
                    Body::from(body.to_string())
                })
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let cache = response
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&bytes)}));
    (status, body, cache)
}

#[tokio::test]
async fn http_round_trip_uses_runner_and_preserves_empty_routes_and_private_handoff() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let runner = FakeRunner::new().await;
    let (code, status, cache) = call(router(), "GET", "/status", Value::Null).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(status["wireguard"]["state"], "stopped");
    assert_eq!(status["tailscale"]["version"], "1.78.1");
    assert_eq!(status["tailscale"]["magic_dns_suffix"], "tail1234.ts.net");
    assert_eq!(
        status["tailscale"]["approved_routes"],
        json!(["10.0.0.0/8"])
    );
    assert_eq!(status["tailscale"]["self"]["connection"], "direct");
    assert_eq!(
        status["tailscale"]["self"]["key_expiry"],
        "2027-01-15T10:00:00Z"
    );
    assert_eq!(status["tailscale"]["peers"][0]["connection"], "relay");
    assert_eq!(status["tailscale"]["peers"][0]["relay"], "sfo");
    assert_eq!(
        status["tailscale"]["peers"][0]["last_handshake"],
        "2026-12-01T12:00:00Z"
    );
    assert_eq!(cache, "no-store");
    call(router(), "GET", "/wireguard/peers", Value::Null).await;
    assert_eq!(
        runner.seen.lock().unwrap().len(),
        1,
        "compatibility endpoints share status snapshot"
    );
    let (code, peer, _) = call(
        router(),
        "POST",
        "/wireguard/peers",
        json!({"public_key":"public","name":"Phone"}),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED);
    assert_eq!(peer["peer"]["allowed_ips"], "10.66.66.3/32");
    let request = runner.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(request["action"], "wg_add_peer");
    assert_eq!(request["options"]["name"], "Phone");
    assert!(
        request.get("allowed_ips").is_none(),
        "missing address requests allocation"
    );
    call(router(), "GET", "/status", Value::Null).await;
    assert_eq!(
        runner
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["action"] == "network_status")
            .count(),
        2,
        "mutations invalidate cached status"
    );
    let (code, body, cache) = call(router(), "POST", "/wireguard/keygen", json!({})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(cache, "no-store");
    assert_eq!(body["private_key"], "one-time-synthetic-key");
    let (code, _, _) = call(router(), "POST", "/tailscale/routes", json!({"routes":[]})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        runner.seen.lock().unwrap().last().unwrap()["routes"],
        Value::Null,
        "empty routes use model default without making the request invalid"
    );
    // Deserialize the actual wire payload to prove omission still means clear-all.
    let wire: NetworkRunnerRequest =
        serde_json::from_value(runner.seen.lock().unwrap().last().unwrap().clone()).unwrap();
    assert!(wire.routes.is_empty());
    let (code, body, _) = call(
        router(),
        "POST",
        "/tailscale/connect",
        json!({"reauth":true}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(body["backend_state"], "NeedsLogin");
    assert_eq!(
        runner.seen.lock().unwrap().last().unwrap()["options"]["reauth"],
        true
    );
    let (code, _, _) = call(
        router(),
        "POST",
        "/tailscale/settings",
        json!({"exit_node":""}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        runner.seen.lock().unwrap().last().unwrap()["options"]["exit_node"],
        ""
    );
}

#[tokio::test]
async fn http_errors_keep_messages_and_reject_unknown_arguments_before_dispatch() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let runner = FakeRunner::new().await;
    let (code, error, _) = call(
        router(),
        "POST",
        "/wireguard/peers",
        json!({"public_key":"public","name":"duplicate"}),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT);
    assert_eq!(error["code"], "CONFLICT");
    assert!(error["message"].as_str().unwrap().contains("overlaps"));
    let count = runner.seen.lock().unwrap().len();
    for payload in [
        json!({"public_key":"public","args":["--help"]}),
        json!({"public_key":"public","options":{"service_action":"stop"}}),
    ] {
        let (code, _, _) = call(router(), "POST", "/wireguard/peers", payload).await;
        assert!(code.is_client_error());
    }
    let (code, _, _) = call(
        router(),
        "POST",
        "/anything/service",
        json!({"action":"start"}),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _, _) = call(
        router(),
        "POST",
        "/wireguard/service",
        json!({"action":"start;whoami"}),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(runner.seen.lock().unwrap().len(), count);
}

#[tokio::test]
async fn actual_admin_router_blocks_unauthenticated_network_operations() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let runner = FakeRunner::new().await;
    for (method, path, body) in [
        ("GET", "/api/v1/admin/network/status", Value::Null),
        ("POST", "/api/v1/admin/network/tailscale/connect", json!({})),
        (
            "POST",
            "/api/v1/admin/network/tailscale/routes",
            json!({"routes":[]}),
        ),
        (
            "PUT",
            "/api/v1/admin/network/wireguard/peers/key",
            json!({"name":"changed"}),
        ),
    ] {
        let (code, _, _) = call(crate::routes::build_router(), method, path, body).await;
        assert!(
            matches!(code, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "{path}: {code}"
        );
    }
    assert!(runner.seen.lock().unwrap().is_empty());
}

/// The API used to pass the runner's JSON on as it was, so every body has to be
/// equal to what the runner sent.
#[tokio::test]
async fn every_body_is_the_one_the_runner_sent() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let runner = FakeRunner::new().await;
    for (method, path, payload) in [
        ("GET", "/status", Value::Null),
        ("POST", "/wireguard/keygen", json!({})),
        (
            "POST",
            "/wireguard/peers",
            json!({"public_key":"public","name":"Phone"}),
        ),
        ("PUT", "/wireguard/peers/public", json!({"name":"Tablet"})),
        ("DELETE", "/wireguard/peers/public", json!({})),
        (
            "POST",
            "/tailscale/routes",
            json!({"routes":["10.0.0.0/8"]}),
        ),
        ("POST", "/tailscale/connect", json!({"reauth":false})),
        ("POST", "/tailscale/settings", json!({"accept_routes":true})),
        ("POST", "/tailscale/disconnect", json!({})),
        ("POST", "/tailscale/logout", json!({})),
        ("POST", "/wireguard/service", json!({"action":"restart"})),
        ("GET", "/diagnostics?provider=tailscale", Value::Null),
    ] {
        let (code, body, cache) = call(router(), method, path, payload).await;
        assert!(code.is_success(), "{method} {path}: {code}");
        assert_eq!(cache, "no-store", "{method} {path}");
        assert_eq!(
            Some(body),
            runner.sent.lock().unwrap().last().cloned(),
            "{method} {path}"
        );
    }

    let status = runner_output("network_status", &Value::Null);
    for (path, body) in [
        (
            "/wireguard/peers",
            json!({"peers":status["wireguard"]["peers"]}),
        ),
        (
            "/tailscale/peers",
            json!({"peers":status["tailscale"]["peers"]}),
        ),
        ("/tailscale/status", status["tailscale"].clone()),
        ("/tailscale/routes", status["tailscale"].clone()),
    ] {
        assert_eq!(
            call(router(), "GET", path, Value::Null).await.1,
            body,
            "{path}"
        );
    }
}

#[test]
fn the_status_without_a_runner_is_the_one_the_old_code_sent() {
    let status = unavailable("connection refused");
    let message = "Privileged VPN runner is unavailable: connection refused. Check aetherflow-runner in Services.";
    assert_eq!(
        serde_json::to_value(&status).unwrap(),
        json!({"platform":std::env::consts::OS,"runner_available":false,
            "checked_at":status.checked_at,"wireguard_available":false,"tailscale_available":false,
            "wireguard":{"installed":false,"state":"error","error":message,"interface":"wg0","public_key":"",
                "listen_port":"","address":[],"peers":[],"service_state":"unknown","config_available":false},
            "tailscale":{"installed":false,"state":"error","error":message,"backend_state":"Unknown",
                "self":null,"peers":[],"health":[],"advertised_routes":[],"accept_routes":false,
                "advertise_exit_node":false,"exit_node":"","exit_node_allow_lan_access":false,
                "magic_dns":false,"route_approval":"managed_in_admin_console","service_state":"unknown"}})
    );
}

#[test]
fn an_unreadable_runner_answer_does_not_put_a_key_into_the_error() {
    let output = r#"{"private_key":"public","public_key":{"a synthetic private key":1}}"#;
    let quoted = r#""a synthetic private key""#;
    assert!(serde_json::from_str::<WireGuardKeyPair>(quoted)
        .unwrap_err()
        .to_string()
        .contains("a synthetic private key"));
    for output in [output, quoted] {
        let error = parse_output::<WireGuardKeyPair>("wg_keygen", output).unwrap_err();
        assert_eq!(format!("{error:#}"), "Invalid network runner response");
    }
}
